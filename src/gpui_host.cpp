// Copyright (c) 2026, Aegisub Project
// SPDX-License-Identifier: BSD-3-Clause

/// @file
/// @brief Headless host process for the GPUI frontend.
///
/// The host owns the document, the bridge socket and the video/audio decode
/// pipeline. It draws nothing: every surface the user sees is a GPUI window in
/// the frontend process, which talks to this process over a loopback socket.
/// This file is the whole of the host's startup: build the configuration, open
/// the document, start the socket, launch the frontend and pump the loop.

#include "localisation.h"
#include "auto4_base.h"
#include "auto4_lua_factory.h"
#include "command/command.h"
#include "crash_writer.h"
#include "export_fixstyle.h"
#include "export_framerate.h"
#include "format.h"
#include "gpui_bridge.h"
#include "gpui_loop.h"
#include "include/aegisub/context.h"
#include "include/aegisub/hotkey.h"
#include "libresrc/libresrc.h"
#include "options.h"
#include "project.h"
#include "subtitles_provider_libass.h"
#include "utils.h"
#include "version.h"

#include <libaegisub/dispatch.h>
#include <libaegisub/exception.h>
#if defined(_WIN32)
#include <libaegisub/charset_conv_win.h>
#endif
#include <libaegisub/fs.h>
#include <libaegisub/log.h>
#include <libaegisub/mru.h>
#include <libaegisub/option.h>
#include <libaegisub/path.h>
#include <libaegisub/util.h>


#include <chrono>
#include <csignal>
#include <cstdio>
#include <cstdlib>
#include <filesystem>
#include <memory>
#include <string>
#include <string_view>
#include <vector>

#if defined(__APPLE__)
#include <mach-o/dyld.h>
#include <spawn.h>
#include <sys/wait.h>
#include <unistd.h>
extern char **environ;
#elif defined(_WIN32)
#include <process.h>
#include <windows.h>
#include <shellapi.h>
#include <shobjidl.h>
// windows.h defines GetMessage as GetMessageW, which hides agi::Exception::GetMessage.
#undef GetMessage
#else
#include <spawn.h>
#include <sys/wait.h>
#include <unistd.h>
extern char **environ;
#endif

namespace config {
agi::Path *path = nullptr;
agi::Options *opt = nullptr;
agi::MRUManager *mru = nullptr;
Automation4::AutoloadScriptManager *global_scripts = nullptr;
}

namespace {
using namespace std::chrono_literals;

#if defined(_WIN32)
constexpr wchar_t kAegisubAppUserModelId[] = L"Aegisub.NeoAegisub";

void SetAegisubAppUserModelId() {
	// Keep the host and the GPUI child in one taskbar group. The installer
	// shortcut uses the same ID, so a pinned shortcut launches into that group.
	SetCurrentProcessExplicitAppUserModelID(kAegisubAppUserModelId);
}
#endif

void StartupLog(std::string const& message) {
	LOG_I("startup") << message;
}

std::filesystem::path ExecutablePath(char const *argv0) {
#if defined(__APPLE__)
	char buffer[4096];
	uint32_t size = sizeof buffer;
	if (_NSGetExecutablePath(buffer, &size) == 0) {
		std::error_code error;
		auto resolved = std::filesystem::weakly_canonical(buffer, error);
		if (!error) return resolved;
	}
#elif defined(_WIN32)
	wchar_t buffer[MAX_PATH];
	if (GetModuleFileNameW(nullptr, buffer, MAX_PATH) > 0)
		return std::filesystem::path(buffer);
#else
	std::error_code error;
	auto resolved = std::filesystem::read_symlink("/proc/self/exe", error);
	if (!error) return resolved;
#endif
	if (argv0 && *argv0) {
		std::error_code error;
		auto resolved = std::filesystem::weakly_canonical(argv0, error);
		if (!error) return resolved;
	}
	return {};
}

/// The frontend sits next to the host in an installed bundle and under
/// gpui-prototype/target/release in a checkout.
std::filesystem::path FrontendPath(std::filesystem::path const& executable) {
	std::string const name =
#if defined(_WIN32)
		"aegisub-gpui-prototype.exe";
#else
		"aegisub-gpui-prototype";
#endif
	if (!executable.empty()) {
		auto sibling = executable.parent_path() / name;
		if (std::filesystem::exists(sibling)) return sibling;
	}

	std::vector<std::filesystem::path> roots;
	std::error_code error;
	roots.push_back(std::filesystem::current_path(error));
	if (!executable.empty()) {
		auto directory = executable.parent_path();
		roots.push_back(directory);
#if defined(__APPLE__)
		// aegisub.app/Contents/MacOS/aegisub -> the checkout above the bundle
		if (directory.filename() == "MacOS" && directory.parent_path().filename() == "Contents")
			roots.push_back(directory.parent_path().parent_path().parent_path().parent_path());
#endif
	}
	for (auto const& root : roots) {
		auto candidate = root / "gpui-prototype" / "target" / "release" / name;
		if (std::filesystem::exists(candidate)) return candidate;
	}
	return {};
}

/// A child process the host watches: when the frontend exits there is no UI
/// left, so the host shuts down.
class ChildProcess {
public:
	ChildProcess() = default;
	~ChildProcess() { Kill(); }
	ChildProcess(ChildProcess const&) = delete;
	ChildProcess& operator=(ChildProcess const&) = delete;

	bool Spawn(std::filesystem::path const& program, std::vector<std::string> const& arguments) {
#if defined(_WIN32)
		std::wstring application = program.wstring();
		std::wstring command_line = L"\"" + application + L"\"";
		for (auto const& argument : arguments) {
			auto wide = agi::charset::ConvertW(argument);
			bool quote = wide.empty() || wide.find_first_of(L" \t\"") != std::wstring::npos;
			command_line += L' ';
			if (quote) command_line += L'"';
			command_line += wide;
			if (quote) command_line += L'"';
		}
		// CreateProcessW dereferences lpStartupInfo; it is not an optional pointer.
		STARTUPINFOW startup {};
		startup.cb = sizeof startup;
		PROCESS_INFORMATION info {};
		BOOL started = CreateProcessW(application.c_str(), command_line.data(), nullptr, nullptr,
			FALSE, 0, nullptr, nullptr, &startup, &info);
		if (!started) return false;
		process = info.hProcess;
		CloseHandle(info.hThread);
		return true;
#else
		std::vector<std::string> storage;
		storage.reserve(arguments.size() + 1);
		storage.push_back(program.string());
		storage.insert(storage.end(), arguments.begin(), arguments.end());
		std::vector<char *> argv;
		argv.reserve(storage.size() + 1);
		for (auto& argument : storage) argv.push_back(argument.data());
		argv.push_back(nullptr);

		char **child_env = environ;
#if defined(__APPLE__)
		// libmpv's Cocoa backend replaces NSApp.applicationIconImage with the
		// mpv icon unless MPVBUNDLE=true tells it the host owns an app bundle.
		char mpv_bundle[] = "MPVBUNDLE=true";
		std::vector<char *> envp;
		if (environ) {
			for (char **entry = environ; *entry; ++entry) {
				if (std::string_view(*entry).starts_with("MPVBUNDLE=")) continue;
				envp.push_back(*entry);
			}
		}
		envp.push_back(mpv_bundle);
		envp.push_back(nullptr);
		child_env = envp.data();
#endif

		pid_t child = 0;
		posix_spawn_file_actions_t actions;
		posix_spawn_file_actions_init(&actions);
		int const result = posix_spawn(&child, program.c_str(), &actions, nullptr, argv.data(), child_env);
		posix_spawn_file_actions_destroy(&actions);
		if (result != 0) return false;
		pid = child;
		return true;
#endif
	}

	bool Running() {
#if defined(_WIN32)
		return process && WaitForSingleObject(process, 0) == WAIT_TIMEOUT;
#else
		if (!pid) return false;
		int status = 0;
		pid_t const result = waitpid(pid, &status, WNOHANG);
		if (result == 0) return true;
		pid = 0;
		return false;
#endif
	}

	void Kill() {
#if defined(_WIN32)
		if (process) {
			TerminateProcess(process, 0);
			CloseHandle(process);
			process = nullptr;
		}
#else
		if (pid) {
			kill(pid, SIGTERM);
			int status = 0;
			waitpid(pid, &status, 0);
			pid = 0;
		}
#endif
	}

private:
#if defined(_WIN32)
	void *process = nullptr;
#else
	pid_t pid = 0;
#endif
};

int Run(char const *argv0, std::vector<std::string> const& files) {
	// LogSink creates a serial queue, so the dispatch service has to exist
	// before the sink. Starting the workers first is safe: they do not log
	// until something posts a thunk.
	agi::dispatch::Init([](agi::dispatch::Thunk thunk) {
		gpui::EventLoop::Current().Post(std::move(thunk));
	});

	// Logging has to exist before anything can log: every Path and Options
	// step reports through it.
	agi::log::log = new agi::log::LogSink;
#ifdef _DEBUG
	agi::log::log->Subscribe(std::make_unique<agi::log::EmitSTDOUT>());
#endif

	StartupLog("Initialise locale");
	agi::util::InitLocale();

	config::path = new agi::Path;

	StartupLog("Create log writer");
	auto log_directory = config::path->Decode("?user/log/");
	agi::fs::CreateDirectory(log_directory);
	agi::log::log->Subscribe(std::make_unique<agi::log::JsonEmitter>(log_directory));
	CleanCache(log_directory, "*.json", 10, 1000);

	StartupLog("Load user configuration");
	config::opt = new agi::Options(config::path->Decode("?user/config.json"), GET_DEFAULT_CONFIG(default_config));
	try {
		config::opt->ConfigUser();
	}
	catch (agi::Exception const& err) {
		LOG_E("config/init") << "Caught exception: " << err.GetMessage();
	}

	crash_writer::Initialize(config::path->Decode("?user"));

	StartupLog("Init commands");
	cmd::init_builtin_commands();
	hotkey::init();

	StartupLog("Load MRU");
	config::mru = new agi::MRUManager(config::path->Decode("?user/mru.json"),
		GET_DEFAULT_CONFIG(default_mru), config::opt);

	StartupLog("Store options back");
	OPT_SET("Version/Last Version")->SetInt(GetSVNRevision());

	StartupLog("Initialize final locale");
	auto language = OPT_GET("App/Language")->GetString();
#ifdef WITH_GPUI_DEFAULT
	// The GPUI workspace only ships Chinese strings, so it runs in Chinese
	// unless the stored language actually has a catalog.
	if (language.empty() || !agi::i18n::HasLanguage(language))
		language = "zh_CN";
#else
	if (language.empty() || (language != "en_US" && !agi::i18n::HasLanguage(language)))
		language = agi::i18n::RecommendLanguage();
#endif
	agi::i18n::SetLanguage(language);

	StartupLog("Load plugins");
	Automation4::ScriptFactory::Register(std::make_unique<Automation4::LuaScriptFactory>());
	libass::CacheFonts();

	StartupLog("Register export filters");
	AssExportFilterChain::Register(std::make_unique<AssFixStylesFilter>());
	AssExportFilterChain::Register(std::make_unique<AssTransformFramerateFilter>());

	auto context = std::make_unique<agi::Context>();

	StartupLog("Start bridge");
	auto bridge = std::make_unique<GpuiBridge>(context.get(), [&] {
		if (files.empty()) return;
		StartupLog("Open command line files");
		std::vector<agi::fs::path> paths(files.begin(), files.end());
		context->project->LoadList(paths);
	});
	if (!bridge->Start()) {
		std::fprintf(stderr, "gpui-host: could not start the bridge\n");
		return 1;
	}

	auto const executable = ExecutablePath(argv0);
	auto frontend = FrontendPath(executable);
	if (frontend.empty()) {
		std::fprintf(stderr, "gpui-host: aegisub-gpui-prototype not found\n");
		return 1;
	}

	auto const endpoint = bridge->Endpoint();
	auto const token = bridge->Token();
	ChildProcess child;
#if defined(_WIN32)
	auto host = agi::charset::ConvertW(executable.native());
#else
	auto const& host = executable.native();
#endif
	if (!child.Spawn(frontend, {"--bridge", endpoint, "--token", token, "--host", host})) {
		std::fprintf(stderr, "gpui-host: could not launch %s\n", frontend.string().c_str());
		return 1;
	}

	auto& loop = gpui::EventLoop::Current();
	loop.Attach(&bridge->Server());

	gpui::Timer watch_frontend;
	watch_frontend.on_tick = [&] {
		if (!child.Running()) {
			loop.Stop();
		}
	};
	watch_frontend.Start(250);

	StartupLog("Initialization complete");
	loop.Run();

	StartupLog("Loop finished");
	watch_frontend.Stop();
	child.Kill();
	bridge->Stop();
	loop.Attach(nullptr);
	bridge.reset();

	// The context owns the document, the controllers and the bridge's client
	// state, so it has to go before the configuration it reads from.
	StartupLog("Reset context");
	context.reset();

	StartupLog("Clear globals");
	delete config::global_scripts;
	config::global_scripts = nullptr;
	AssExportFilterChain::Clear();
	hotkey::clear();
	cmd::clear();
	StartupLog("Delete configuration");
	delete config::mru;
	delete config::opt;
	crash_writer::Cleanup();
	// Keep this last: background tasks post their results through the log.
	StartupLog("Delete log");
	delete agi::log::log;
	agi::log::log = nullptr;
	config::mru = nullptr;
	config::opt = nullptr;
	delete config::path;
	config::path = nullptr;
	return 0;
}

}

int HostMain(std::string const& argv0, std::vector<std::string> const& files) {
	try {
		return Run(argv0.c_str(), files);
	}
	catch (agi::Exception const& err) {
		std::fprintf(stderr, "gpui-host: %s\n", err.GetMessage().c_str());
	}
	catch (std::exception const& err) {
		std::fprintf(stderr, "gpui-host: %s\n", err.what());
	}
	catch (...) {
		std::fprintf(stderr, "gpui-host: unknown error during startup\n");
	}
	return 1;
}

int main(int argc, char **argv) {
#if defined(_WIN32)
	SetAegisubAppUserModelId();
#endif
	std::vector<std::string> files;
	for (int i = 1; i < argc; ++i)
		files.emplace_back(argv[i]);
	return HostMain(argc > 0 ? argv[0] : "", files);
}

#ifdef _WIN32
// The executable is linked with the Windows subsystem, so the CRT looks for
// WinMain rather than main. Parse the command line ourselves because the
// __argc/__argv globals are not populated for a WinMain entry point.
int WINAPI WinMain(HINSTANCE, HINSTANCE, LPSTR, int) {
	int argc = 0;
	LPWSTR *argv = CommandLineToArgvW(GetCommandLineW(), &argc);
	std::string argv0;
	std::vector<std::string> files;
	if (argv) {
		if (argc > 0)
			argv0 = agi::charset::ConvertW(std::wstring_view(argv[0]));
		for (int i = 1; i < argc; ++i)
			files.emplace_back(agi::charset::ConvertW(std::wstring_view(argv[i])));
		LocalFree(argv);
	}
	return HostMain(argv0, files);
}
#endif
