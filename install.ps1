# One-line Windows installer for Lisc:
#   irm https://raw.githubusercontent.com/libcyz/Lisc/main/install.ps1 | iex
#
# Optional env vars:
#   $env:LISC_VERSION = "v0.1.0"
#   $env:LISC_INSTALL_DIR = "$env:LOCALAPPDATA\Programs\lisc"

$ErrorActionPreference = "Stop"

$Repo = "libcyz/Lisc"
$BinName = "lisc.exe"
$Version = if ($env:LISC_VERSION) { $env:LISC_VERSION } else { "latest" }
$InstallDir = if ($env:LISC_INSTALL_DIR) { $env:LISC_INSTALL_DIR } else { Join-Path $env:LOCALAPPDATA "Programs\lisc" }
$Asset = "lisc-windows-x86_64.zip"

$BaseUrl = if ($Version -eq "latest") {
    "https://github.com/$Repo/releases/latest/download"
} else {
    "https://github.com/$Repo/releases/download/$Version"
}

$TmpDir = Join-Path ([System.IO.Path]::GetTempPath()) ("lisc-install-" + [System.Guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Path $TmpDir -Force | Out-Null

try {
    $ZipPath = Join-Path $TmpDir $Asset
    $SumsPath = Join-Path $TmpDir "SHA256SUMS.txt"

    Write-Host "[lisc] Downloading $Asset ($Version)..."
    Invoke-WebRequest -Uri "$BaseUrl/$Asset" -OutFile $ZipPath -UseBasicParsing

    try {
        Invoke-WebRequest -Uri "$BaseUrl/SHA256SUMS.txt" -OutFile $SumsPath -UseBasicParsing
        $ExpectedLine = Get-Content $SumsPath | Where-Object { $_ -match $Asset } | Select-Object -First 1
        if ($ExpectedLine) {
            $Expected = ($ExpectedLine -split '\s+')[0].ToLower()
            $Actual = (Get-FileHash -Path $ZipPath -Algorithm SHA256).Hash.ToLower()
            if ($Actual -ne $Expected) {
                throw "SHA256 mismatch for $Asset (expected $Expected, got $Actual)"
            }
            Write-Host "[lisc] SHA256 verified."
        }
    } catch {
        # Ignore if SHA256SUMS.txt is absent
    }

    Expand-Archive -Path $ZipPath -DestinationPath $TmpDir -Force
    New-Item -ItemType Directory -Path $InstallDir -Force | Out-Null
    Copy-Item (Join-Path $TmpDir $BinName) (Join-Path $InstallDir $BinName) -Force

    # Add install dir to user PATH if missing
    $UserPath = [Environment]::GetEnvironmentVariable("Path", "User")
    if ($UserPath -notlike "*$InstallDir*") {
        [Environment]::SetEnvironmentVariable("Path", "$UserPath;$InstallDir", "User")
        $env:Path = "$env:Path;$InstallDir"
        Write-Host "[lisc] Added $InstallDir to user PATH (reopen terminal if needed)."
    }

    Write-Host "[lisc] Installed to $(Join-Path $InstallDir $BinName)"
    if (-not (Get-Command mpv -ErrorAction SilentlyContinue)) {
        Write-Host "[lisc] Warning: 'mpv' is required for playback (e.g. winget install mpv.net or scoop install mpv)."
    }
    Write-Host "[lisc] Run 'lisc' to start listening."
} finally {
    Remove-Item -Path $TmpDir -Recurse -Force -ErrorAction SilentlyContinue
}
