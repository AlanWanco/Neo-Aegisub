# Neo Aegisub

Neo Aegisub is a desktop subtitle editor for Windows, macOS and Linux. It pairs the [Aegisub](https://github.com/TypesettingTools/Aegisub) subtitle engine with a Rust workspace built on GPUI.

[Download a development build](#development-builds) · [Build from source](#building-neo-aegisub) · [Developer documentation](docs/developer_docs.md)

## Screenshots

![Dark workspace with video preview, audio waveform, subtitle editor and timing grid](docs/screenshots/workspace-dark.png)

| Workspace (Light) | Visual Typesetting |
| :---: | :---: |
| ![Neo Aegisub Workspace (Light)](docs/screenshots/workspace-light.png) | ![Neo Aegisub Visual Typesetting](docs/screenshots/visual-typesetting-dark.png) |

## Working with subtitles

- **Timing** — Read dialogue directly on the waveform and change playback speed while keeping voices at their original pitch.
- **Video preview** — Place video beside the editor or above it. In the stacked layout, drag the divider to adjust the preview height. The picture fits the width and stays aligned to the bottom so you can see subtitles even when the top is cropped.
- **Navigation** — Collapse the sidebar to an icon strip and use the same button to expand it. In portrait windows, open the three-line menu to reach the sidebar tools. Windows and Linux also fold the main menus into this button when space runs out. macOS keeps the native menu bar.

## Development builds

Sign in to GitHub, open a recent [Meson CI run](https://github.com/AlanWanco/Neo-Aegisub/actions/workflows/ci.yml) and scroll to **Artifacts**. Each platform builds independently. If a run fails, check the job for your platform.

| Platform | Artifact |
| --- | --- |
| Windows x64 | `Windows MSVC Release - portable` |
| Windows ARM64 | `Windows ARM64 Release - portable` |
| macOS on Apple Silicon | `macOS arm64 Release - ad-hoc installer` |
| Linux x86-64 | `Ubuntu Release - linux binary` |
| Linux ARM64 | `Ubuntu ARM64 Release - linux binary` |

On Windows, extract the GitHub download and the portable ZIP inside it. Keep the extracted files together and launch `aegisub.exe`.

## Building Neo Aegisub

Install Git, Python 3, a current stable Rust toolchain with Cargo, Meson, Ninja and CMake. Follow the platform instructions below from the repository root. The first build downloads dependencies.

```bash
git clone https://github.com/AlanWanco/Neo-Aegisub.git
cd Neo-Aegisub
```

Cargo builds the GPUI frontend. Meson builds the C++ host and uses `gpui_frontend` to install the matching frontend beside it. Start the host (`aegisub`) to open the workspace. The commands below assume Cargo's default target directory.

### Windows

Install Visual Studio with the Desktop development with C++ workload and Windows SDK. Add [GNU gettext](https://mlocati.github.io/articles/gettext-iconv-windows.html) to `PATH` for translations. Run these commands in an x64 Visual Studio Developer PowerShell.

```powershell
cargo build --release --locked --manifest-path gpui-prototype/Cargo.toml
$frontend = "$PWD\gpui-prototype\target\release\aegisub-gpui-prototype.exe"
meson setup build --buildtype=release -Ddefault_library=static -Dgpui_default=true "-Dgpui_frontend=$frontend"
Copy-Item $frontend build\
meson compile -C build
```

For a portable ZIP, put `7z.exe` on `PATH` and run the following commands. The installer target also requires Inno Setup (`iscc.exe`). See the [CI workflow](.github/workflows/ci.yml) for the full x64 and ARM64 dependency options.

```powershell
.\tools\win-installer-setup.ps1 "$PWD\build" "$PWD" x64 -PrepareOnly
ninja -C build win-portable
```

To build the installer, run `meson compile -C build win-installer`.

### macOS

Use Apple Silicon with the Xcode command line tools and Homebrew. For a local build with Homebrew libraries, run the following commands.

```bash
brew install meson cmake ninja pkg-config libass boost zlib ffms2 fftw hunspell uchardet icu4c mpv
export PKG_CONFIG_PATH="$(brew --prefix icu4c)/lib/pkgconfig${PKG_CONFIG_PATH:+:$PKG_CONFIG_PATH}"
cargo build --release --locked --manifest-path gpui-prototype/Cargo.toml
frontend="$PWD/gpui-prototype/target/release/aegisub-gpui-prototype"
meson setup build -Dgpui_default=true -Dgpui_frontend="$frontend"
cp "$frontend" build/
meson compile -C build
```

#### Build a local DMG

Homebrew bottles target the macOS release they were built for, which may be
newer than Neo Aegisub's default deployment target. For a local package, target
the current macOS major release and explicitly request an ad-hoc signature.
The resulting DMG is for development and personal use on that macOS release;
release packages use CI's source-built dependencies and the
[macOS release-signing process](docs/developer_docs.md#macos-release-signing).

```bash
deployment_target="$(sw_vers -productVersion)"
meson setup build_static \
  -Ddefault_library=static \
  -Dbuildtype=debugoptimized \
  -Dbuild_osx_bundle=true \
  -Dgpui_default=true -Dgpui_frontend="$frontend" \
  -Dmacos_deployment_target="${deployment_target}" \
  --force-fallback-for=boost
cp "$frontend" build_static/
meson compile -C build_static
meson test -C build_static --verbose
export AEGISUB_BUNDLE_SIGNATURE=-
meson compile osx-bundle -C build_static
meson compile osx-build-dmg -C build_static
```

### Linux

On Ubuntu, install the native dependencies and build both executables.

```bash
sudo apt install build-essential pkg-config meson ninja-build cmake gettext intltool \
  libx11-dev libxkbcommon-dev libxkbcommon-x11-dev libwayland-dev libfreetype6-dev \
  libfontconfig1-dev libass-dev libboost-all-dev zlib1g-dev icu-devtools libicu-dev \
  libpulse-dev libasound2-dev libopenal-dev libffms2-dev libfftw3-dev libhunspell-dev \
  libuchardet-dev libcurl4-gnutls-dev libgl1-mesa-dev libgtest-dev libgmock-dev
cargo build --release --locked --manifest-path gpui-prototype/Cargo.toml
frontend="$PWD/gpui-prototype/target/release/aegisub-gpui-prototype"
meson setup build --prefix=/usr/local --buildtype=release --strip -Db_pch=false \
  -Dsystem_luajit=false -Ddefault_library=static -Dgpui_default=true -Dgpui_frontend="$frontend"
cp "$frontend" build/
meson compile -C build
sudo meson install -C build --skip-subprojects luajit
```

#### Packaging
Use LuaJIT with Lua 5.2 compatibility enabled. The command above selects the bundled LuaJIT subproject because some distributions disable this option. See [the upstream packaging discussion](https://github.com/TypesettingTools/Aegisub/issues/239) for details.

When linking against libstdc++, use version 6.0.32 or later to avoid [GCC bug 95048](https://gcc.gnu.org/bugzilla/show_bug.cgi?id=95048). Check the version explicitly if you skip the test suite.

For a distribution build with Meson downloads disabled, prepare the LuaJIT sources and install the other build dependencies in advance. Use the `frontend` path from the Linux build above.

```bash
meson subprojects download luajit
meson subprojects packagefiles --apply luajit
meson setup builddir --wrap-mode=nodownload --prefix=/usr --buildtype=release \
  -Dsystem_luajit=false -Ddefault_library=static -Dtests=false \
  -Dgpui_default=true -Dgpui_frontend="$frontend"
meson compile -C builddir
meson install -C builddir --skip-subprojects luajit
```

## License

See [LICENCE](LICENCE) and the individual source files for license terms. Official Windows and macOS builds that include FFTW3 are distributed under GPLv2.
