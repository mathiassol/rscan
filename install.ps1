# rscan installer for Windows
#   irm https://raw.githubusercontent.com/mathiassol/rscan/main/install.ps1 | iex
#
# Installs the latest release to %LOCALAPPDATA%\Programs\rscan and adds it to
# your user PATH. Set $env:RSCAN_INSTALL_DIR to choose another folder, and
# $env:RSCAN_NO_MODIFY_PATH=1 to leave PATH alone.
# Falls back to `cargo install` when no prebuilt binary is available.

$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'   # makes Invoke-WebRequest much faster

$repo = 'mathiassol/rscan'
$arch = if ([System.Runtime.InteropServices.RuntimeInformation]::OSArchitecture -eq 'Arm64') { 'aarch64' } else { 'x86_64' }
$target = "$arch-pc-windows-msvc"
$asset = "rscan-$target.zip"
$dir = if ($env:RSCAN_INSTALL_DIR) { $env:RSCAN_INSTALL_DIR } else { Join-Path $env:LOCALAPPDATA 'Programs\rscan' }

Write-Host ""
Write-Host "  Installing rscan ($target)" -ForegroundColor Cyan

$tmp = Join-Path ([System.IO.Path]::GetTempPath()) ("rscan-" + [guid]::NewGuid())
New-Item -ItemType Directory -Force -Path $tmp | Out-Null
try {
    $base = if ($env:RSCAN_BASE_URL) { $env:RSCAN_BASE_URL } else { "https://github.com/$repo/releases/latest/download" }
    $url = "$base/$asset"
    $zip = Join-Path $tmp $asset
    $downloaded = $true
    try {
        Invoke-WebRequest -Uri $url -OutFile $zip -UseBasicParsing
    } catch {
        $downloaded = $false
    }

    if ($downloaded) {
        # Verify checksum when the release provides one.
        try {
            $sumFile = Join-Path $tmp "$asset.sha256"
            Invoke-WebRequest -Uri "$url.sha256" -OutFile $sumFile -UseBasicParsing
            $expected = ((Get-Content $sumFile -Raw).Trim() -split '\s+')[0].ToLower()
            $actual = (Get-FileHash $zip -Algorithm SHA256).Hash.ToLower()
            if ($expected -ne $actual) { throw "Checksum mismatch for $asset (expected $expected, got $actual)" }
            Write-Host "  Checksum verified" -ForegroundColor DarkGray
        } catch [System.Net.WebException] { }

        Expand-Archive -Path $zip -DestinationPath $tmp -Force
        New-Item -ItemType Directory -Force -Path $dir | Out-Null
        Copy-Item -Path (Join-Path $tmp 'rscan.exe') -Destination (Join-Path $dir 'rscan.exe') -Force
    } elseif (Get-Command cargo -ErrorAction SilentlyContinue) {
        Write-Host "  No prebuilt binary found - building from source with cargo (takes a few minutes)..." -ForegroundColor Yellow
        cargo install --git "https://github.com/$repo" --locked
        if ($LASTEXITCODE -ne 0) { throw "cargo install failed" }
        Write-Host "  Installed to $env:USERPROFILE\.cargo\bin" -ForegroundColor Green
        return
    } else {
        throw "No prebuilt binary for $target and cargo is not installed. Install Rust from https://rustup.rs and re-run."
    }

    # Add to the user PATH (persistent) and to this session. Opt out: $env:RSCAN_NO_MODIFY_PATH = 1
    $userPath = [Environment]::GetEnvironmentVariable('Path', 'User')
    if (-not $env:RSCAN_NO_MODIFY_PATH -and -not (($userPath -split ';') -contains $dir)) {
        [Environment]::SetEnvironmentVariable('Path', ($userPath.TrimEnd(';') + ";$dir").TrimStart(';'), 'User')
        Write-Host "  Added $dir to your PATH (restart other terminals to pick it up)" -ForegroundColor DarkGray
    }
    if (-not (($env:Path -split ';') -contains $dir)) { $env:Path += ";$dir" }

    $version = & (Join-Path $dir 'rscan.exe') --version
    Write-Host "  Installed $version to $dir" -ForegroundColor Green
    Write-Host ""
    Write-Host "  Try:  rscan            (dashboard)"
    Write-Host "        rscan projects   (list all your projects)"
    Write-Host "        rscan clean -n   (preview what can be freed)"
    Write-Host ""
} finally {
    Remove-Item -Recurse -Force $tmp -ErrorAction SilentlyContinue
}
