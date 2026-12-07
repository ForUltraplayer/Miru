<#
.FILE scripts/fetch-binaries.ps1
.BRIEF Downloads the official scrcpy v5.0.1 Windows release, verifies its SHA-256 against
       src-tauri/resources/bin/SOURCE.txt and extracts the 13 bundled binaries (unmodified).

.EXAMPLE
  powershell -ExecutionPolicy Bypass -File scripts/fetch-binaries.ps1
.EXAMPLE
  # Extract into another folder (e.g. to compare with existing files)
  powershell -ExecutionPolicy Bypass -File scripts/fetch-binaries.ps1 -Destination C:\temp\bin
#>
param(
    [string]$Destination = (Join-Path $PSScriptRoot "..\src-tauri\resources\bin")
)

$ErrorActionPreference = "Stop"
$ProgressPreference = "SilentlyContinue"

$Version = "5.0.1"
$Archive = "scrcpy-win64-v$Version.zip"
$Url = "https://github.com/Genymobile/scrcpy/releases/download/v$Version/$Archive"
$Files = @(
    "adb.exe", "AdbWinApi.dll", "AdbWinUsbApi.dll",
    "avcodec-63.dll", "avformat-63.dll", "avutil-61.dll", "swresample-7.dll",
    "SDL3.dll", "libusb-1.0.dll",
    "scrcpy.exe", "scrcpy-server", "scrcpy.png", "disconnected.png"
)

$sourceTxt = Join-Path $PSScriptRoot "..\src-tauri\resources\bin\SOURCE.txt"
$match = Select-String -Path $sourceTxt -Pattern '^SHA256\s*:\s*([0-9a-fA-F]{64})' | Select-Object -First 1
if (-not $match) { throw "SHA256 line not found in $sourceTxt" }
$expected = $match.Matches[0].Groups[1].Value.ToUpperInvariant()

$work = Join-Path ([IO.Path]::GetTempPath()) ("miru-fetch-" + [guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Path $work | Out-Null
try {
    $zip = Join-Path $work $Archive
    Write-Host "Downloading $Url"
    Invoke-WebRequest -Uri $Url -OutFile $zip -UseBasicParsing
    $actual = (Get-FileHash -Algorithm SHA256 $zip).Hash
    if ($actual -ne $expected) { throw "SHA-256 mismatch: expected $expected, got $actual" }
    Write-Host "SHA-256 verified: $actual"

    $extract = Join-Path $work "x"
    Expand-Archive -Path $zip -DestinationPath $extract
    $src = Join-Path $extract "scrcpy-win64-v$Version"

    New-Item -ItemType Directory -Force -Path $Destination | Out-Null
    foreach ($name in $Files) {
        $from = Join-Path $src $name
        if (-not (Test-Path $from)) { throw "missing in archive: $name" }
        $to = Join-Path $Destination $name
        # Identical files are left untouched (an adb.exe in use cannot be overwritten).
        if ((Test-Path $to) -and ((Get-FileHash $to).Hash -eq (Get-FileHash $from).Hash)) {
            Write-Host "  same   $name"
            continue
        }
        Copy-Item -Path $from -Destination $to -Force
        Write-Host "  copied $name"
    }
    Write-Host "Done: $($Files.Count) files in $((Resolve-Path $Destination).Path)"
}
finally {
    Remove-Item -Recurse -Force $work -ErrorAction SilentlyContinue
}
