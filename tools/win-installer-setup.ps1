#!/usr/bin/env powershell

param (
  [Parameter(Position = 0, Mandatory = $true)]
  [ValidateNotNullOrEmpty()]
  [string]$BuildRoot,
  [Parameter(Position = 1, Mandatory = $true)]
  [ValidateNotNullOrEmpty()]
  [string]$SourceRoot,
  [Parameter(Position = 2)]
  [ValidateSet('x64', 'arm64')]
  [string]$Architecture = 'x64',
  [ValidateNotNullOrEmpty()]
  [string]$DepCtrlVersion = "0.8.1",
  # Skip compiling translations, to package without a Meson build tree
  [switch]$NoBuild
)

$ErrorActionPreference = 'Stop'

$InstallerDir = Join-Path $SourceRoot "packages\win_installer" | Resolve-Path
$DepsDir = Join-Path $BuildRoot "installer-deps"
if (!(Test-Path $DepsDir)) {
	New-Item -ItemType Directory -Path $DepsDir | Out-Null
}

$Env:BUILD_ROOT = $BuildRoot
$Env:SOURCE_ROOT = $SourceRoot

$GitHeaders = @{}
if (Test-Path 'Env:GITHUB_TOKEN') {
	$GitHeaders = @{ 'Authorization' = 'Bearer ' + $Env:GITHUB_TOKEN }
}

# DependencyControl
$DepCtrlDir = Join-Path $DepsDir "DependencyControl"

function Get-CachedDepCtrlVersion {
	param([Parameter(Mandatory = $true)][string]$Root)
	$module = Join-Path $Root "automation\include\l0\DependencyControl.moon"
	if (!(Test-Path -LiteralPath $module -PathType Leaf)) {
		return $null
	}
	$marker = Select-String -LiteralPath $module -Pattern 'version:\s*"([^"]+)".*--\s*@\{l0\.DependencyControl:version\}' |
		Select-Object -First 1
	if (!$marker) {
		return $null
	}
	$marker.Matches[0].Groups[1].Value
}

if ((Get-CachedDepCtrlVersion $DepCtrlDir) -ne $DepCtrlVersion) {
	$depCtrlUrl = "https://github.com/TypesettingTools/DependencyControl/releases/download/v$DepCtrlVersion/DependencyControl-v$DepCtrlVersion.zip"
	$depCtrlStagingDir = Join-Path $DepsDir ("DependencyControl-{0}" -f [guid]::NewGuid().ToString("N"))
	$depCtrlZip = Join-Path $depCtrlStagingDir "DependencyControl.zip"

	try {
		New-Item -ItemType Directory -Path $depCtrlStagingDir | Out-Null
		Invoke-WebRequest $depCtrlUrl -OutFile $depCtrlZip -UseBasicParsing
		7z x $depCtrlZip "-o$depCtrlStagingDir"
		if ($LASTEXITCODE -ne 0) {
			throw "Failed to extract DependencyControl (7z exited with code $LASTEXITCODE)"
		}

		$stagedVersion = Get-CachedDepCtrlVersion $depCtrlStagingDir
		if (!$stagedVersion) {
			throw "DependencyControl archive did not contain a versioned automation\include\l0\DependencyControl.moon"
		}
		if ($stagedVersion -ne $DepCtrlVersion) {
			throw "DependencyControl archive contains version $stagedVersion, expected $DepCtrlVersion"
		}

		Remove-Item -LiteralPath $depCtrlZip
		if (Test-Path -LiteralPath $DepCtrlDir) {
			Remove-Item -LiteralPath $DepCtrlDir -Recurse -Force
		}
		Rename-Item -LiteralPath $depCtrlStagingDir -NewName (Split-Path $DepCtrlDir -Leaf)
		Write-Host "DependencyControl v$DepCtrlVersion has been downloaded to $DepCtrlDir"
	} finally {
		if (Test-Path -LiteralPath $depCtrlStagingDir) {
			Remove-Item -LiteralPath $depCtrlStagingDir -Recurse -Force -ErrorAction SilentlyContinue
		}
	}
} else {
	Write-Host "DependencyControl v$DepCtrlVersion already cached at $DepCtrlDir"
}

# Avisynth
# $AviSynthDir = Join-Path $DepsDir "AviSynthPlus64"
# if (!(Test-Path $AviSynthDir)) {
# 	$avsReleases = Invoke-WebRequest "https://api.github.com/repos/AviSynth/AviSynthPlus/releases/latest" -Headers $GitHeaders -UseBasicParsing | ConvertFrom-Json
# 	$avsUrl = $avsReleases.assets[0].browser_download_url
# 	$avsArchive = Join-Path $DepsDir "AviSynthPlus.7z"
# 	Invoke-WebRequest $avsUrl -OutFile $avsArchive -UseBasicParsing
# 	7z x $avsArchive "-o$DepsDir"
# 	Rename-Item (Join-Path $DepsDir (Get-ChildItem -Path $DepsDir -Filter "AviSynthPlus_*" -Directory).Name) $AviSynthDir
# 	Remove-Item $avsArchive
# }

# Aegisub ships the official Windows LGPL libmpv build beside its executables.
# Pin a stable release and verify both the archive and the DLL.
$LibmpvVersion = 'v0.42.0'
$LibmpvPins = @{
    x64   = @{ Target = 'x86_64'; Sha256 = '8e5f77430efc53ef175804ba6618527e3af0448a0dcabf04d3cc72659d1a6fce'; DllSha256 = '94fb87247732c59915cd59808bc582e843a71c22214b7b6c1e5563aa8149cef4'; Machine = 0x8664 }
    arm64 = @{ Target = 'aarch64'; Sha256 = 'e5092a8ec0878127fcac2c33d15c566c569bd9dcf13cee4829ae91a2770abbcb'; DllSha256 = 'e2279bc2f05e1a7fb834159ba05527f1cf3d03f66646cbfde50bd1742515a28a'; Machine = 0xAA64 }
}

function Get-Sha256 {
    param([Parameter(Mandatory = $true)][string]$Path)
    $hasher = [Security.Cryptography.SHA256]::Create()
    try {
        $stream = [IO.File]::OpenRead($Path)
        try {
            [BitConverter]::ToString($hasher.ComputeHash($stream)).Replace('-', '').ToLowerInvariant()
        } finally {
            $stream.Dispose()
        }
    } finally {
        $hasher.Dispose()
    }
}

function Get-PeMachine {
    param([Parameter(Mandatory = $true)][string]$Path)
    $data = [IO.File]::ReadAllBytes($Path)
    $peOffset = [BitConverter]::ToInt32($data, 0x3C)
    if (-not ($data[$peOffset] -eq 0x50 -and $data[$peOffset + 1] -eq 0x45 -and $data[$peOffset + 2] -eq 0 -and $data[$peOffset + 3] -eq 0)) {
        throw "Invalid PE header: $Path"
    }
    [BitConverter]::ToUInt16($data, $peOffset + 4)
}

$LibmpvDir = Join-Path $DepsDir "libmpv\$Architecture"
$LibmpvDll = Join-Path $LibmpvDir "libmpv-2.dll"
$LibmpvPin = $LibmpvPins[$Architecture]
$LibmpvName = "libmpv-$LibmpvVersion-$($LibmpvPin.Target)-w64-mingw32-lgpl.zip"
$LibmpvUrl = "https://github.com/mpv-player/mpv/releases/download/$LibmpvVersion/$LibmpvName"
# The ZIP carries mpv's LGPL-2.1 text. The release also requires the v3 texts
# for the combined binary with LGPL FFmpeg.
$LibmpvLicenses = @{
    'LICENSE.LGPL'   = '72b672113d642cbb8ef5dcc76938db801983c56e50b1400ab930f1a64d6dc8d9'
    'LICENSE.LGPLv3' = 'da7eabb7bafdf7d3ae5e9f223aa5bdc1eece45ac569dc21b3b037520b4464768'
    'LICENSE.GPLv3'  = '8ceb4b9ee5adedde47b31e975c1d90c73ad27b6b165a1dcd80c7c545eb65b903'
}
$libmpvReady = (Test-Path -LiteralPath $LibmpvDll -PathType Leaf) -and
    (Test-Path -LiteralPath (Join-Path $LibmpvDir "PROVENANCE.txt") -PathType Leaf) -and
    (Get-Sha256 $LibmpvDll) -eq $LibmpvPin.DllSha256
foreach ($name in $LibmpvLicenses.Keys) {
    if (!$libmpvReady) { break }
    $path = Join-Path $LibmpvDir $name
    $libmpvReady = (Test-Path -LiteralPath $path -PathType Leaf) -and
        (Get-Sha256 $path) -eq $LibmpvLicenses[$name]
}
if (!$libmpvReady) {
    New-Item -ItemType Directory -Path $LibmpvDir -Force | Out-Null
    $LibmpvArchive = Join-Path $LibmpvDir $LibmpvName
    $LibmpvStage = Join-Path $LibmpvDir "stage"
    try {
        Invoke-WebRequest $LibmpvUrl -OutFile $LibmpvArchive -UseBasicParsing
        $archiveSha = Get-Sha256 $LibmpvArchive
        if ($archiveSha -ne $LibmpvPin.Sha256) {
            throw "libmpv archive SHA256 is $archiveSha, expected $($LibmpvPin.Sha256)"
        }
        7z x $LibmpvArchive "-o$LibmpvStage" -y | Out-Null
        if ($LASTEXITCODE -ne 0) {
            throw "Failed to extract libmpv (7z exited with code $LASTEXITCODE)"
        }
        $stagedDll = Join-Path $LibmpvStage 'libmpv-2.dll'
        $libmpvMachine = Get-PeMachine $stagedDll
        if ($libmpvMachine -ne $LibmpvPin.Machine) {
            throw "libmpv-2.dll machine type 0x$('{0:X4}' -f $libmpvMachine) does not match $Architecture (0x$('{0:X4}' -f $LibmpvPin.Machine))"
        }
        $dllSha = Get-Sha256 $stagedDll
        if ($dllSha -ne $LibmpvPin.DllSha256) {
            throw "libmpv-2.dll SHA256 is $dllSha, expected $($LibmpvPin.DllSha256)"
        }
        foreach ($version in @('LGPLv3', 'GPLv3')) {
            Invoke-WebRequest "https://raw.githubusercontent.com/FFmpeg/FFmpeg/n8.0.2/COPYING.$version" `
                -OutFile (Join-Path $LibmpvStage "LICENSE.$version") -UseBasicParsing
        }
        foreach ($name in $LibmpvLicenses.Keys) {
            $licenseActual = Get-Sha256 (Join-Path $LibmpvStage $name)
            if ($licenseActual -ne $LibmpvLicenses[$name]) {
                throw "$name SHA256 is $licenseActual, expected $($LibmpvLicenses[$name])"
            }
        }
        foreach ($name in $LibmpvLicenses.Keys) {
            Copy-Item -LiteralPath (Join-Path $LibmpvStage $name) -Destination $LibmpvDir -Force
        }
        Set-Content -LiteralPath (Join-Path $LibmpvDir "PROVENANCE.txt") -Value @(
            "libmpv ($Architecture)"
            "Source: $LibmpvUrl"
            "Archive SHA256: $archiveSha"
            "libmpv-2.dll SHA256: $dllSha"
            "Release and source: https://github.com/mpv-player/mpv/releases/tag/$LibmpvVersion"
            "Build recipe: https://github.com/mpv-player/mpv/blob/$LibmpvVersion/ci/build-mingw64-full.sh"
            'License: upstream LGPLv3 build. LICENSE.LGPL comes from the ZIP. LICENSE.LGPLv3 and LICENSE.GPLv3 come from FFmpeg n8.0.2.'
        )
        Copy-Item -LiteralPath $stagedDll -Destination $LibmpvDll -Force
    } finally {
        Remove-Item -LiteralPath $LibmpvStage -Recurse -Force -ErrorAction SilentlyContinue
        Remove-Item -LiteralPath $LibmpvArchive -Force -ErrorAction SilentlyContinue
    }
    Write-Host "libmpv ($Architecture) staged at $LibmpvDll"
} else {
    Write-Host "libmpv ($Architecture) already cached at $LibmpvDll"
}

# VSFilter
$VSFilterDir = Join-Path $DepsDir "VSFilter"
if ($Architecture -eq 'x64' -and !(Test-Path $VSFilterDir)) {
	New-Item -ItemType Directory -Path $VSFilterDir | Out-Null
	$vsFilterReleases = Invoke-WebRequest "https://api.github.com/repos/pinterf/xy-VSFilter/releases/latest" -Headers $GitHeaders -UseBasicParsing | ConvertFrom-Json
	$vsFilterUrl = $vsFilterReleases.assets[0].browser_download_url
	$vsFilterArchive = Join-Path $VSFilterDir "VSFilter.7z"
	Invoke-WebRequest $vsFilterUrl -OutFile $vsFilterArchive -UseBasicParsing
	7z x $vsFilterArchive "-o$VSFilterDir"
	Remove-Item $vsFilterArchive
}

# VC++ redistributable
$RedistDir = Join-Path $DepsDir "VC_redist"
$RedistName = "VC_redist.$Architecture.exe"
$RedistPath = Join-Path $RedistDir $RedistName
if (!(Test-Path $RedistPath)) {
	New-Item -ItemType Directory -Path $RedistDir -Force | Out-Null
	Invoke-WebRequest "https://aka.ms/vs/17/release/$RedistName" -OutFile $RedistPath -UseBasicParsing
}

# Dictionaries
$DictionariesDir = Join-Path $DepsDir "dictionaries"
if (!(Test-Path $DictionariesDir)) {
	New-Item -ItemType Directory -Path $DictionariesDir | Out-Null
	Invoke-WebRequest https://raw.githubusercontent.com/TypesettingTools/Aegisub-dictionaries/master/dicts/en_US.aff -OutFile (Join-Path $DictionariesDir "en_US.aff") -UseBasicParsing
	Invoke-WebRequest https://raw.githubusercontent.com/TypesettingTools/Aegisub-dictionaries/master/dicts/en_US.dic -OutFile (Join-Path $DictionariesDir "en_US.dic") -UseBasicParsing
}

# Installer localization
$LangsDir = Join-Path $DepsDir "innosetup-langs"
if (!(Test-Path $LangsDir)) {
	New-Item -ItemType Directory -Path $LangsDir | Out-Null
	$LangBaseUrl = "https://raw.github.com/jrsoftware/issrc/is-6_7_3/Files/Languages/Unofficial"
	$Languages = @(
		'Greek', 'Basque', 'Galician', 'Indonesian',
		'SerbianCyrillic', 'SerbianLatin', 'ChineseSimplified', 'ChineseTraditional'
	)
	foreach ($lang in $Languages) {
		Invoke-WebRequest "$LangBaseUrl/$lang.isl" -OutFile (Join-Path $LangsDir "$lang.isl") -UseBasicParsing
	}
}

# Aegisub localization
if (!$NoBuild) {
	meson compile -C $BuildRoot aegisub-gmo
	if(!$?) { Exit $LASTEXITCODE }
}

# Invoke InnoSetup
$IssUrl = Join-Path $InstallerDir "aegisub_depctrl.iss"
if ($Architecture -eq 'arm64') {
	iscc /DARM64 $IssUrl
} else {
	iscc $IssUrl
}
if(!$?) { Exit $LASTEXITCODE }
