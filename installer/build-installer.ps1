#Requires -Version 5.1
Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

$RepoRoot = Split-Path -Parent $PSScriptRoot
Push-Location $RepoRoot
try {
    # 1. Read version from Cargo.toml (single source of truth)
    $cargoToml = Get-Content -Path (Join-Path $RepoRoot "Cargo.toml") -Encoding UTF8
    $version = $null
    foreach ($line in $cargoToml) {
        if ($line -match '^\s*version\s*=\s*"([^"]+)"') {
            $version = $Matches[1]
            break
        }
    }
    if (-not $version) {
        throw "Could not determine version from Cargo.toml."
    }
    Write-Host "IconCorner version: $version"

    # 2. Build release binary
    Write-Host "Building release binary..."
    & cargo build --release
    if ($LASTEXITCODE -ne 0) {
        throw "cargo build --release failed (exit code: $LASTEXITCODE)"
    }

    # 3. Locate Inno Setup 6 (ISCC.exe)
    $candidates = @(
        (Join-Path $env:LOCALAPPDATA "Programs\Inno Setup 6\ISCC.exe"),
        "C:\Program Files (x86)\Inno Setup 6\ISCC.exe",
        "C:\Program Files\Inno Setup 6\ISCC.exe"
    )
    $iscc = $candidates | Where-Object { Test-Path $_ } | Select-Object -First 1
    if (-not $iscc) {
        $cmd = Get-Command ISCC.exe -ErrorAction SilentlyContinue
        if ($cmd) { $iscc = $cmd.Source }
    }
    if (-not $iscc) {
        throw "Inno Setup 6 (ISCC.exe) was not found."
    }
    Write-Host "Using ISCC: $iscc"

    # 4. Build installer
    $issPath = Join-Path $PSScriptRoot "IconCorner.iss"
    & $iscc "/DAppVersion=$version" $issPath
    if ($LASTEXITCODE -ne 0) {
        throw "ISCC.exe failed (exit code: $LASTEXITCODE)"
    }

    $outExe = Join-Path $PSScriptRoot ("Output\IconCorner-Setup-{0}.exe" -f $version)
    if (Test-Path $outExe) {
        $item = Get-Item $outExe
        Write-Host ("Built installer: {0} ({1:N0} bytes)" -f $item.FullName, $item.Length)
    } else {
        throw "Installer output not found: $outExe"
    }
}
finally {
    Pop-Location
}
