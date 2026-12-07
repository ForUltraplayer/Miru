<#
.FILE scripts/build-release.ps1
.BRIEF Clean release build: remaps local build paths out of miru.exe, builds the NSIS installer,
       assembles the portable ZIP, fetches the LGPL corresponding sources and writes SHA256SUMS.txt.

Prerequisites: npm install, scripts/fetch-binaries.ps1 (13 binaries in src-tauri/resources/bin).

.EXAMPLE
  powershell -ExecutionPolicy Bypass -File scripts/build-release.ps1
.EXAMPLE
  # Separate cargo output folder (e.g. when target\release is locked by a running miru.exe)
  powershell -ExecutionPolicy Bypass -File scripts/build-release.ps1 -TargetDir src-tauri\target\release-v010
#>
param(
    [string]$TargetDir = "",
    [string]$OutDir = "",
    [switch]$SkipSources
)

$ErrorActionPreference = "Stop"
$ProgressPreference = "SilentlyContinue"

$root = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
if (-not $TargetDir) { $TargetDir = Join-Path $root "src-tauri\target" }
$TargetDir = [IO.Path]::GetFullPath([IO.Path]::Combine($root, $TargetDir))
$version = (Get-Content (Join-Path $root "src-tauri\tauri.conf.json") -Raw | ConvertFrom-Json).version
if (-not $OutDir) { $OutDir = Join-Path $root "artifacts\v$version" }
$OutDir = [IO.Path]::GetFullPath([IO.Path]::Combine($root, $OutDir))

$binDir = Join-Path $root "src-tauri\resources\bin"
$binFiles = @(
    "adb.exe", "AdbWinApi.dll", "AdbWinUsbApi.dll",
    "avcodec-63.dll", "avformat-63.dll", "avutil-61.dll", "swresample-7.dll",
    "SDL3.dll", "libusb-1.0.dll",
    "scrcpy.exe", "scrcpy-server", "scrcpy.png", "disconnected.png",
    "SOURCE.txt", "LICENSE.txt"
)
$missing = $binFiles | Where-Object { -not (Test-Path (Join-Path $binDir $_)) }
if ($missing) { throw "missing in src-tauri/resources/bin: $($missing -join ', '). Run scripts/fetch-binaries.ps1 first." }

# ---- 1. Build with path remapping -------------------------------------------------------------
# Absolute paths of the cargo registry, the workspace and the target folder are replaced so that
# panic locations and debug strings in miru.exe do not contain the local user profile path.
# When several prefixes match, rustc applies the last one, so the most specific comes last.
$cargoHome = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { Join-Path $env:USERPROFILE ".cargo" }
$cargoHome = [IO.Path]::GetFullPath($cargoHome).TrimEnd('\')
$flags = @(
    "--remap-path-prefix=$cargoHome=/cargo",
    "--remap-path-prefix=$root=/miru",
    "--remap-path-prefix=$($TargetDir.TrimEnd('\'))=/target"
)
$env:CARGO_ENCODED_RUSTFLAGS = $flags -join [char]0x1f
$env:CARGO_TARGET_DIR = $TargetDir
Write-Host "CARGO_TARGET_DIR=$TargetDir"

Push-Location $root
try {
    npx tauri build
    if ($LASTEXITCODE -ne 0) { throw "tauri build failed ($LASTEXITCODE)" }
}
finally {
    Pop-Location
    Remove-Item Env:CARGO_ENCODED_RUSTFLAGS -ErrorAction SilentlyContinue
    Remove-Item Env:CARGO_TARGET_DIR -ErrorAction SilentlyContinue
}

$exe = Join-Path $TargetDir "release\miru.exe"
$setup = Join-Path $TargetDir "release\bundle\nsis\Miru_${version}_x64-setup.exe"
foreach ($f in $exe, $setup) { if (-not (Test-Path $f)) { throw "build output not found: $f" } }

# ---- 2. Path leak check on miru.exe (ASCII, UTF-8 and UTF-16LE, case-insensitive) ----------------
$bytes = [IO.File]::ReadAllBytes($exe)
$texts = @([Text.Encoding]::ASCII.GetString($bytes), [Text.Encoding]::UTF8.GetString($bytes), [Text.Encoding]::Unicode.GetString($bytes))
$needles = @($env:USERPROFILE, $cargoHome, $root, $TargetDir, ("\" + $env:USERNAME + "\"), "\Users\", "/Users/") |
    Where-Object { $_ } | Select-Object -Unique
$leaks = foreach ($n in $needles) {
    foreach ($t in $texts) {
        if ($t.IndexOf($n, [StringComparison]::OrdinalIgnoreCase) -ge 0) { $n; break }
    }
}
if ($leaks) { throw "local path found in miru.exe: $(@($leaks).Count) pattern(s). Release aborted." }
Write-Host "miru.exe path check: 0 hits"

# ---- 3. Assemble release assets ---------------------------------------------------------------
if (Test-Path $OutDir) { Remove-Item -Recurse -Force $OutDir }
New-Item -ItemType Directory -Path $OutDir | Out-Null
Copy-Item $setup (Join-Path $OutDir "Miru_${version}_x64-setup.exe")

$stage = Join-Path ([IO.Path]::GetTempPath()) ("miru-portable-" + [guid]::NewGuid().ToString("N"))
$pkg = Join-Path $stage "Miru"
New-Item -ItemType Directory -Path (Join-Path $pkg "resources\bin") | Out-Null
try {
    Copy-Item $exe $pkg
    foreach ($f in "LICENSE", "NOTICE", "THIRD_PARTY_NOTICES.md") { Copy-Item (Join-Path $root $f) $pkg }
    Copy-Item -Recurse (Join-Path $root "LICENSES") $pkg
    foreach ($f in $binFiles) { Copy-Item (Join-Path $binDir $f) (Join-Path $pkg "resources\bin") }
    if (Get-ChildItem -Recurse $pkg -Filter *.pdb) { throw "pdb found in portable staging" }
    $zip = Join-Path $OutDir "Miru_${version}_x64-portable.zip"
    Compress-Archive -Path (Join-Path $pkg "*") -DestinationPath $zip
}
finally {
    Remove-Item -Recurse -Force $stage -ErrorAction SilentlyContinue
}

# ---- 4. LGPL corresponding sources (pinned by scrcpy v5.0.1 app/deps) ---------------------------
if (-not $SkipSources) {
    $sources = @(
        @{ Name = "ffmpeg-9.0.2.tar.xz"; Url = "https://ffmpeg.org/releases/ffmpeg-9.0.2.tar.xz"; Sha = "8c3850283eb25fa026482078a04051e0be17347b09ef81a0849bec15a96e002e" },
        @{ Name = "libusb-1.0.30.tar.gz"; Url = "https://github.com/libusb/libusb/archive/refs/tags/v1.0.30.tar.gz"; Sha = "2ae28adb0bb9558c86135c4e1c11b320b0805461e207a64a6e520a114094bf07" }
    )
    foreach ($s in $sources) {
        $dest = Join-Path $OutDir $s.Name
        Write-Host "Downloading $($s.Url)"
        Invoke-WebRequest -Uri $s.Url -OutFile $dest -UseBasicParsing
        $h = (Get-FileHash -Algorithm SHA256 $dest).Hash.ToLowerInvariant()
        if ($h -ne $s.Sha) { throw "SHA-256 mismatch for $($s.Name): $h" }
    }
}

# ---- 5. SHA256SUMS.txt -------------------------------------------------------------------------
$sums = Get-ChildItem $OutDir -File | Where-Object Name -ne "SHA256SUMS.txt" | Sort-Object Name | ForEach-Object {
    "{0}  {1}" -f (Get-FileHash -Algorithm SHA256 $_.FullName).Hash.ToLowerInvariant(), $_.Name
}
[IO.File]::WriteAllText((Join-Path $OutDir "SHA256SUMS.txt"), (($sums -join "`n") + "`n"))
Write-Host "Release assets in $OutDir"
Get-Content (Join-Path $OutDir "SHA256SUMS.txt")
