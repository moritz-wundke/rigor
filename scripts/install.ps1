# Rigor binary installer for Windows PowerShell (verifies SHA-256 checksums).
# Usage:
#   irm https://github.com/moritz-wundke/rigor/releases/latest/download/install.ps1 | iex

$ErrorActionPreference = "Stop"

$Repo = if ($env:RIGOR_REPO) { $env:RIGOR_REPO } else { "moritz-wundke/rigor" }
$InstallDir = if ($env:RIGOR_INSTALL_DIR) { $env:RIGOR_INSTALL_DIR } else { Join-Path $HOME ".rigor\bin" }
$Version = $env:RIGOR_VERSION

if (-not $Version) {
    $Release = Invoke-RestMethod -Uri "https://api.github.com/repos/$Repo/releases/latest"
    $Version = $Release.tag_name
}

if (-not $Version) {
    throw "Could not determine latest Rigor release tag. Set `$env:RIGOR_VERSION = 'v1.0.0'`."
}

$Target = "x86_64-pc-windows-msvc"
$Archive = "rigor-$Version-$Target.zip"
$BaseUrl = "https://github.com/$Repo/releases/download/$Version"

$TmpDir = Join-Path ([System.IO.Path]::GetTempPath()) ("rigor-install-" + [System.Guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Force -Path $TmpDir | Out-Null

try {
    $ArchivePath = Join-Path $TmpDir $Archive
    $ShaPath = Join-Path $TmpDir "$Archive.sha256"

    Write-Host "[RIGOR] Downloading $Archive..."
    Invoke-WebRequest -Uri "$BaseUrl/$Archive" -OutFile $ArchivePath
    Invoke-WebRequest -Uri "$BaseUrl/$Archive.sha256" -OutFile $ShaPath

    $ExpectedHash = ((Get-Content $ShaPath -Raw).Trim() -split '\s+')[0].ToLower()
    $ActualHash = (Get-FileHash -Path $ArchivePath -Algorithm SHA256).Hash.ToLower()

    if ($ExpectedHash -ne $ActualHash) {
        throw "SHA-256 checksum mismatch for $Archive (expected $ExpectedHash, got $ActualHash)"
    }

    Expand-Archive -Path $ArchivePath -DestinationPath $TmpDir -Force
    New-Item -ItemType Directory -Force -Path $InstallDir | Out-Null
    Copy-Item -Path (Join-Path $TmpDir "rigor.exe") -Destination (Join-Path $InstallDir "rigor.exe") -Force

    $UserPath = [Environment]::GetEnvironmentVariable("Path", "User")
    if (-not ($UserPath -split ';' | Where-Object { $_ -eq $InstallDir })) {
        $NewPath = if ($UserPath) { "$InstallDir;$UserPath" } else { $InstallDir }
        [Environment]::SetEnvironmentVariable("Path", $NewPath, "User")
        $env:Path = "$InstallDir;$env:Path"
        Write-Host "[RIGOR] Added $InstallDir to your User PATH."
    }

    Write-Host "[RIGOR] Installed rigor $Version to $InstallDir\rigor.exe"
}
finally {
    Remove-Item -Recurse -Force $TmpDir -ErrorAction SilentlyContinue
}
