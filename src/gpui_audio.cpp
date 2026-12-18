// Copyright (c) 2026, Aegisub Project
// SPDX-License-Identifier: BSD-3-Clause

#include "gpui_audio.h"
#include "gpui_loop.h"

#include "audio_controller.h"
#include "audio_karaoke.h"
#include "ass_dialogue.h"
#include "audio_renderer.h"
#include "audio_renderer_spectrum.h"
#include "audio_rendering_style.h"
#include "audio_renderer_waveform.h"
#include "audio_timing.h"
#include "include/aegisub/context.h"
#include "options.h"
#include "project.h"
#include "selection_controller.h"
#include "video_controller.h"

#include <libaegisub/audio/provider.h>
#include <libaegisub/ass/karaoke.h>
#include <libaegisub/character_count.h>
#include <libaegisub/cajun/writer.h>

#include <algorithm>
#include <condition_variable>
#include <deque>
#include <functional>
#include <mutex>
#include <thread>
#include <cmath>
#include <cstdio>
#include <limits>
#include <sstream>
#include <stdexcept>

namespace {
std::string encode(json::Object const& object) {
	std::ostringstream stream;
	agi::JsonWriter::Write(object, stream);
	auto response = stream.str();
	response.erase(std::remove(response.begin(), response.end(), '\n'), response.end());
	return response;
}

int integer(json::Object const& object, const char *key, int lower, int upper) {
	int64_t number = static_cast<json::Integer const&>(object.at(key));
	if (number < lower || number > upper) throw std::invalid_argument("audio value is out of range");
	return static_cast<int>(number);
}

bool flag(json::Object const& object, const char *key) {
	auto value = object.find(key);
	return value != object.end() && static_cast<json::Boolean const&>(value->second);
}

class StyleRanges final : public AudioRenderingStyleRanges {
public:
	json::Array ranges;

	void AddRange(int start, int end, AudioRenderingStyle style, int row) override {
		if (style != AudioStyle_Inactive && style != AudioStyle_Selected) return;
		json::Object range;
		range["start"] = start;
		range["end"] = end;
		range["selected"] = style == AudioStyle_Selected;
		if (row >= 0) range["row"] = row;
		ranges.emplace_back(std::move(range));
	}
};
}

namespace gpui {
struct Audio::Impl {
	struct RenderJob {
		int width = 0;
		int height = 0;
		int start = 0;
		int span = 0;
		int gain = 0;
		uint64_t epoch = 0;
		uint64_t render_revision = 0;
		std::unique_ptr<AudioRendererCanvasProvider> next_renderer;
		size_t cache_max_bytes = 32 * 1024 * 1024;
		std::function<void(RawReply)> done;
	};

	agi::Context *context;
	// Owned exclusively by the render worker thread once started, except under
	// the idle_cv barrier in OnProviderChanged() and ~Impl().
	std::unique_ptr<AudioRendererCanvasProvider> bitmap_provider;
	AudioRenderer renderer;
	std::string configured_mode;
	uint64_t configured_revision = 0;
	int gain = 800;
	uint64_t epoch = 1;
	uint64_t render_revision = 1;
	TimeRange marker_range{0, 12000};
	std::vector<agi::signal::Connection> option_connections;
	agi::signal::Connection provider_connection;
	agi::signal::Connection timing_connection;
	agi::signal::Connection selection_connection;
	std::vector<AudioMarker *> dragging;
	uint64_t gesture = 0;

	std::mutex render_mutex;
	std::condition_variable render_cv;
	std::condition_variable idle_cv;
	std::deque<RenderJob> render_queue;
	agi::AudioProvider *worker_provider = nullptr;
	bool worker_busy = false;
	bool stopping = false;
	std::thread render_thread;

	static RawReply MakeEmptyRenderReply(bool loaded, uint64_t reply_epoch, uint64_t reply_revision) {
		json::Object result;
		result["ok"] = true;
		result["loaded"] = loaded;
		result["epoch"] = static_cast<int64_t>(reply_epoch);
		result["render_revision"] = static_cast<int64_t>(reply_revision);
		result["width"] = static_cast<int64_t>(0);
		result["height"] = static_cast<int64_t>(0);
		result["pixel_format"] = std::string("bgra8");
		result["byte_length"] = static_cast<int64_t>(0);
		result["view_start"] = 0.0;
		result["span"] = static_cast<int64_t>(0);
		return {encode(result), {}};
	}

	explicit Impl(agi::Context *context) : context(context) {
		renderer.SetAmplitudeScale(1);
		renderer.SetCacheMaxSize(32 * 1024 * 1024);
		worker_provider = context->project->AudioProvider();
		renderer.SetAudioProvider(worker_provider);
		provider_connection = context->project->AddAudioProviderListener([this](agi::AudioProvider *provider) {
			OnProviderChanged(provider);
		});
		timing_connection = context->audioController->AddTimingControllerListener([this] {
			dragging.clear(); ++gesture;
		});
		selection_connection = context->selectionController->AddSelectionListener([this] {
			dragging.clear(); ++gesture;
		});
		for (auto name : {"Colour/Audio Display/Spectrum", "Colour/Audio Display/Waveform", "Audio/Display/Waveform Style", "Audio/Renderer/Spectrum/Quality", "Audio/Renderer/Spectrum/FreqCurve", "Audio/Renderer/Spectrum/Memory Max"})
			option_connections.emplace_back(OPT_SUB(name, [this](auto const&) {
				configured_mode.clear();
				std::lock_guard<std::mutex> lock(render_mutex);
				++render_revision;
			}));
		option_connections.emplace_back(OPT_SUB("Audio/Link", [this](auto const&) { SetGain(gain); }));
		SetGain(gain);
		render_thread = std::thread([this] { WorkerLoop(); });
	}

	~Impl() {
		provider_connection.Disconnect();
		timing_connection.Disconnect();
		selection_connection.Disconnect();
		option_connections.clear();
		{
			std::lock_guard<std::mutex> lock(render_mutex);
			stopping = true;
			render_queue.clear();
		}
		render_cv.notify_all();
		if (render_thread.joinable()) render_thread.join();
	}

	void OnProviderChanged(agi::AudioProvider *provider) {
		std::deque<RenderJob> dropped;
		uint64_t next_epoch = 0;
		uint64_t current_revision = 0;
		{
			std::unique_lock<std::mutex> lock(render_mutex);
			++epoch;
			next_epoch = epoch;
			current_revision = render_revision;
			dropped.swap(render_queue);
			idle_cv.wait(lock, [this] { return !worker_busy; });
			worker_provider = provider;
			renderer.SetAudioProvider(provider);
		}
		dragging.clear();
		++gesture;
		marker_range = TimeRange(0, 12000);
		for (auto &job : dropped) {
			if (job.done) job.done(MakeEmptyRenderReply(provider != nullptr, next_epoch, current_revision));
		}
	}

	void WorkerLoop() {
		for (;;) {
			RenderJob job;
			agi::AudioProvider *provider = nullptr;
			uint64_t current_epoch = 0;
			uint64_t current_revision = 0;
			bool run = false;
			{
				std::unique_lock<std::mutex> lock(render_mutex);
				render_cv.wait(lock, [this] { return stopping || !render_queue.empty(); });
				if (stopping) return;
				job = std::move(render_queue.front());
				render_queue.pop_front();
				provider = worker_provider;
				current_epoch = epoch;
				current_revision = render_revision;
				if (provider && job.epoch == current_epoch && job.render_revision == current_revision) {
					worker_busy = true;
					run = true;
				}
			}
			RawReply reply;
			if (!run) {
				reply = MakeEmptyRenderReply(provider != nullptr, current_epoch, current_revision);
			}
			else {
				try {
					if (job.next_renderer) {
						renderer.SetCacheMaxSize(job.cache_max_bytes);
						renderer.SetRenderer(job.next_renderer.get());
						bitmap_provider = std::move(job.next_renderer);
					}
					renderer.SetHeight(job.height);
					renderer.SetMillisecondsPerPixel(static_cast<double>(job.span) / job.width);
					renderer.SetAmplitudeScale(job.gain / 100.f);
					int const first_pixel = static_cast<int>(static_cast<int64_t>(job.start) * job.width / job.span);
					AudioCanvas canvas;
					canvas.Reset(job.width, job.height);
					auto const decode_until = renderer.Render(canvas, first_pixel, AudioStyle_Normal);
					std::vector<unsigned char> pixels(canvas.Data(), canvas.Data() + canvas.Size());
					json::Object result;
					result["ok"] = true;
					result["loaded"] = true;
					result["epoch"] = static_cast<int64_t>(job.epoch);
					result["render_revision"] = static_cast<int64_t>(job.render_revision);
					result["decode_until"] = decode_until;
					result["width"] = static_cast<int64_t>(job.width);
					result["height"] = static_cast<int64_t>(job.height);
					result["pixel_format"] = std::string("bgra8");
					result["byte_length"] = static_cast<int64_t>(pixels.size());
					result["view_start"] = first_pixel * static_cast<double>(job.span) / job.width;
					result["span"] = job.span;
					reply = {encode(result), std::move(pixels)};
				}
				catch (...) {
					reply = MakeEmptyRenderReply(false, current_epoch, current_revision);
				}
				{
					std::lock_guard<std::mutex> lock(render_mutex);
					worker_busy = false;
				}
				idle_cv.notify_all();
			}
			EventLoop::Current().Post([done = std::move(job.done), reply = std::move(reply)]() mutable {
				if (done) done(std::move(reply));
			});
		}
	}

	void SetGain(int value) {
		gain = value;
		if (OPT_GET("Audio/Link")->GetBool()) context->audioController->SetVolume(gain / 100.);
	}

	json::Object State() {
		json::Object result;
		result["loaded"] = !!context->project->AudioProvider();
		result["epoch"] = static_cast<int64_t>(epoch);
		result["render_revision"] = static_cast<int64_t>(render_revision);
		result["snap_distance"] = OPT_GET("Audio/Snap/Distance")->GetInt();
		result["drag_sensitivity"] = OPT_GET("Audio/Start Drag Sensitivity")->GetInt();
		result["drag_timing"] = OPT_GET("Audio/Drag Timing")->GetBool();
		result["lock_scroll"] = OPT_GET("Audio/Lock Scroll on Cursor")->GetBool();
		result["auto_focus"] = OPT_GET("Audio/Auto/Focus")->GetBool();
		result["cursor_time"] = OPT_GET("Audio/Display/Draw/Cursor Time")->GetBool();
		result["subtitle_text"] = OPT_GET("Audio/Display/Draw/Subtitle Text")->GetBool();
		result["boundary_width"] = OPT_GET("Audio/Line Boundaries Thickness")->GetInt();
		auto provider = context->project->AudioProvider();
		result["duration"] = provider ? static_cast<int64_t>(std::min<int64_t>(provider->GetNumSamples() * 1000 / provider->GetSampleRate(), std::numeric_limits<int>::max() - 1)) : 0;
		result["decoded"] = provider ? static_cast<int64_t>(provider->GetDecodedSamples() * 1000 / provider->GetSampleRate()) : 0;
		result["decoded_samples"] = provider ? provider->GetDecodedSamples() : 0;
		result["playing"] = context->audioController->IsPlaying();
		result["position"] = context->audioController->GetPlaybackPosition();
		result["rate"] = context->audioController->GetPlaybackRate();
		result["volume"] = static_cast<int>(std::lround(context->audioController->GetVolume() * 100));
		result["gain"] = gain;
		result["linked"] = OPT_GET("Audio/Link")->GetBool();
		result["autocommit"] = OPT_GET("Audio/Auto/Commit")->GetBool();
		result["autonext"] = OPT_GET("Audio/Next Line on Commit")->GetBool();
		result["autoscroll"] = OPT_GET("Audio/Auto/Scroll")->GetBool();
		result["snap"] = OPT_GET("Audio/Snap/Enable")->GetBool();
		result["spectrum"] = OPT_GET("Audio/Spectrum")->GetBool();
		// How many neighbouring lines the waveform draws; the frontend shows this
		// as a direct switch next to the title instead of a preferences trip.
		result["inactive_mode"] = OPT_GET("Audio/Inactive Lines Display Mode")->GetInt();
		result["medusa"] = OPT_GET("Audio/Medusa Timing Hotkeys")->GetBool();
		result["karaoke"] = context->karaoke->IsEnabled();
		json::Array syllables;
		if (context->karaoke->IsEnabled()) {
			auto active = context->selectionController->GetActiveLine();
			result["pending_splits"] = active && context->karaoke->GetModel().GetText() != active->Text.get();
			for (auto const& syllable : context->karaoke->GetModel()) {
				json::Object syl;
				syl["text"] = syllable.text;
				syl["start"] = syllable.start_time;
				syl["duration"] = syllable.duration;
				syl["tag"] = syllable.tag_type;
				syl["characters"] = static_cast<int64_t>(agi::CharacterCount(syllable.text, agi::IGNORE_NONE));
				syllables.emplace_back(std::move(syl));
			}
		}
		result["syllables"] = std::move(syllables);
		json::Array markers;
		StyleRanges ranges;
		if (auto timing = context->audioController->GetTimingController()) {
			timing->GetRenderingStyles(ranges);
			AudioMarkerVector positions;
			timing->GetMarkers(marker_range, positions);
			// Every provider draws with its own pen, and the seconds ticks are
			// dotted while the structural lines are solid; without the pen the
			// frontend cannot tell a second tick from a keyframe or the play
			// cursor, so all of them looked like the same white line.
			for (auto marker : positions) {
				AudioMarkerStyle const style = marker->GetStyle();
				auto const& colour = style.colour;
				char hex[10];
				// agi::Color stores ASS transparency; the wire uses RGBA opacity.
				snprintf(hex, sizeof hex, "#%02x%02x%02x%02x", colour.r, colour.g, colour.b, 255 - colour.a);
				json::Object item;
				item["time"] = marker->GetPosition();
				item["colour"] = std::string(hex);
				item["width"] = marker->GetWidth() > 0 ? marker->GetWidth() : std::max(1, style.width);
				item["dotted"] = style.dotted;
				markers.emplace_back(std::move(item));
			}
		}
		result["markers"] = std::move(markers);
		result["ranges"] = std::move(ranges.ranges);
		TimeRange range = context->audioController->GetPrimaryPlaybackRange();
		result["start"] = range.begin();
		result["end"] = range.end();
		return result;
	}

	std::unique_ptr<AudioRendererCanvasProvider> BuildRendererIfChanged(std::string const& next_mode, size_t &cache_max_bytes) {
		if (next_mode != "spectrum" && next_mode != "waveform")
			throw std::invalid_argument("audio mode must be waveform or spectrum");
		if (configured_mode == next_mode && configured_revision == render_revision)
			return nullptr;
		std::unique_ptr<AudioRendererCanvasProvider> next;
		if (next_mode == "spectrum") {
			auto spectrum = std::make_unique<AudioSpectrumRenderer>(OPT_GET("Colour/Audio Display/Spectrum")->GetString());
			int const quality = std::clamp<int>(OPT_GET("Audio/Renderer/Spectrum/Quality")->GetInt(), 0, 5);
			int const widths[] = {8, 9, 9, 9, 10, 11};
			int const distances[] = {8, 8, 7, 6, 6, 5};
			spectrum->SetResolution(widths[quality], distances[quality]);
			float const curves[] = {0.001f, 0.125f, 0.333f, 0.425f, 0.999f};
			spectrum->set_reference_frequency_position(curves[std::clamp<int>(OPT_GET("Audio/Renderer/Spectrum/FreqCurve")->GetInt(), 0, 4)]);
			next = std::move(spectrum);
		}
		else {
			next = std::make_unique<AudioWaveformRenderer>(OPT_GET("Colour/Audio Display/Waveform")->GetString());
		}
		cache_max_bytes = static_cast<size_t>(std::clamp<int64_t>(OPT_GET("Audio/Renderer/Spectrum/Memory Max")->GetInt(), 2, 1024)) * 1024 * 1024;
		configured_mode = next_mode;
		configured_revision = render_revision;
		return next;
	}
};

Audio::Audio(agi::Context *context) : impl(std::make_unique<Impl>(context)) { }
Audio::~Audio() = default;

uint64_t Audio::Epoch() const { return impl->epoch; }
uint64_t Audio::RenderRevision() const { return impl->render_revision; }
int64_t Audio::DecodedSamples() const {
	auto provider = impl->context->project->AudioProvider();
	return provider ? provider->GetDecodedSamples() : 0;
}
std::string Audio::Snapshot() { return encode(impl->State()); }

void Audio::RenderAsync(json::Object const& request, std::function<void(RawReply)> done) {
	auto provider = impl->context->project->AudioProvider();
	if (!provider) {
		if (done) done(Impl::MakeEmptyRenderReply(false, impl->epoch, impl->render_revision));
		return;
	}
	Impl::RenderJob job;
	job.width = integer(request, "width", 16, 2048);
	job.height = integer(request, "height", 64, 512);
	job.start = integer(request, "start", 0, std::numeric_limits<int>::max() - 1);
	job.span = integer(request, "span", 100, 600000);
	job.gain = integer(request, "gain", 10, 1000);
	std::string const& requested_mode = static_cast<std::string const&>(request.at("mode"));
	job.next_renderer = impl->BuildRendererIfChanged(requested_mode, job.cache_max_bytes);
	job.done = std::move(done);
	{
		std::lock_guard<std::mutex> lock(impl->render_mutex);
		job.epoch = impl->epoch;
		job.render_revision = impl->render_revision;
		impl->render_queue.push_back(std::move(job));
	}
	impl->render_cv.notify_one();
}

std::string Audio::Interact(json::Object const& request) {
	auto context = impl->context;
	if (!context->project->AudioProvider()) throw std::invalid_argument("no audio is loaded");
	auto timing = context->audioController->GetTimingController();
	if (!timing) throw std::invalid_argument("no audio timing controller is available");
	std::string const& action = request.at("action");
	if (action == "view") {
		int const start = integer(request, "start", 0, std::numeric_limits<int>::max() - 600000);
		int const span = integer(request, "span", 250, 600000);
		impl->marker_range = TimeRange(start, start + span);
	}
	else if (action == "down") {
		int const ms = integer(request, "ms", 0, std::numeric_limits<int>::max() - 1);
		int const sensitivity = integer(request, "sensitivity", 0, 10000);
		int const snap = integer(request, "snap", 0, 10000);
		bool const right = flag(request, "right");
		impl->dragging = right ? timing->OnRightClick(ms, flag(request, "control"), sensitivity, snap)
			: timing->OnLeftClick(ms, flag(request, "control"), flag(request, "alt"), sensitivity, snap);
		++impl->gesture;
	}
	else if (action == "drag" || action == "up") {
		uint64_t const gesture = static_cast<json::Integer const&>(request.at("gesture"));
		if (gesture != impl->gesture) throw std::invalid_argument("audio selection changed during this gesture");
		int const ms = integer(request, "ms", 0, std::numeric_limits<int>::max() - 1);
		int const snap = integer(request, "snap", 0, 10000);
		// A click that did not land on a marker returns an empty marker list.
		// The karaoke timing controller indexes m[0] unconditionally, so passing
		// the empty list through aborts the whole application.
		if (!impl->dragging.empty() && (action == "drag" || flag(request, "dragged")))
			timing->OnMarkerDrag(impl->dragging, ms, snap);
		if (action == "up") impl->dragging.clear();
	}
	else if (action == "karaoke_split" || action == "karaoke_merge" || action == "karaoke_accept" || action == "karaoke_cancel" || action == "karaoke_tag") {
		if (!context->karaoke->IsEnabled()) throw std::invalid_argument("karaoke mode is not enabled");
		impl->dragging.clear(); ++impl->gesture;
		if (action == "karaoke_accept") context->karaoke->CommitSplit();
		else if (action == "karaoke_cancel") context->karaoke->RevertSplit();
		else if (action == "karaoke_tag") {
			std::string const& tag = request.at("tag");
			if (tag != "\\k" && tag != "\\kf" && tag != "\\ko") throw std::invalid_argument("invalid karaoke tag");
			context->karaoke->ChangeTagType(tag);
		}
		else {
			auto const& model = context->karaoke->GetModel();
			int const index = integer(request, "syllable", action == "karaoke_merge" ? 1 : 0, static_cast<int>(model.size()) - 1);
			size_t position = 0;
			if (action == "karaoke_split") {
				auto syllable = model.begin() + index;
				int const character = integer(request, "character", 0, agi::CharacterCount(syllable->text, agi::IGNORE_NONE));
				position = agi::IndexOfCharacter(syllable->text, character);
			}
			context->karaoke->EditSplit(index, position, action == "karaoke_merge");
		}
	}
	else if (action == "snap") OPT_SET("Audio/Snap/Enable")->SetBool(flag(request, "enabled"));
	else if (action == "play") context->audioController->PlayPrimaryRange();
	else if (action == "stop") context->audioController->Stop();
	else if (action == "commit") timing->Commit();
	else if (action == "revert") { impl->dragging.clear(); timing->Revert(); }
	else if (action == "gain") impl->SetGain(integer(request, "value", 10, 1000));
	else if (action == "volume") {
		if (OPT_GET("Audio/Link")->GetBool()) throw std::invalid_argument("volume is linked to waveform gain");
		context->audioController->SetVolume(integer(request, "value", 0, 1000) / 100.);
	}
	else if (action == "rate") {
		double const rate = integer(request, "value", 50, 200) / 100.;
		context->videoController->SetPlaybackRate(rate);
	}
	else throw std::invalid_argument("unknown audio action");
	auto result = impl->State();
	result["ok"] = true;
	result["gesture"] = static_cast<int64_t>(impl->gesture);
	return encode(result);
}
}
