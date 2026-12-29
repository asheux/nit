# Copyright (c) 2026 nit contributors
# SPDX-License-Identifier: GPL-3.0-or-later
# Terms and prior notices: https://github.com/asheux/nit/blob/main/NOTICE
#
# nit installer for Windows.
#
# Usage:
#   irm https://download.nit.tools/install.ps1 | iex
#
# Environment overrides:
#   $env:NIT_VERSION         Tag to install (default: latest). Example: v0.1.0.
#   $env:NIT_INSTALL_DIR     Where to put the binaries (default: $env:USERPROFILE\.nit\bin).
#   $env:NIT_DOWNLOAD_BASE   Override the download host (default: https://download.nit.tools).
#                            Useful for staging buckets or air-gapped mirrors.
#   $env:NIT_NO_MODIFY_PATH  Set to 1 to skip the PATH update.

# Use a child scope so piping the installer to iex leaves the user's
# PowerShell preferences and variables untouched.
& {
$ErrorActionPreference = "Stop"
$ProgressPreference = "SilentlyContinue"

$Version      = if ($env:NIT_VERSION)       { $env:NIT_VERSION }       else { "latest" }
$InstallDir   = if ($env:NIT_INSTALL_DIR)   { $env:NIT_INSTALL_DIR }   else { Join-Path $env:USERPROFILE ".nit\bin" }
$DownloadBase = if ($env:NIT_DOWNLOAD_BASE) { $env:NIT_DOWNLOAD_BASE } else { "https://download.nit.tools" }

function Write-Info($msg)  { Write-Host "info:  $msg" -ForegroundColor Cyan }
function Write-Err($msg)   { throw $msg }

# Detect architecture.
$arch = if ($env:PROCESSOR_ARCHITEW6432) { $env:PROCESSOR_ARCHITEW6432 } else { $env:PROCESSOR_ARCHITECTURE }
switch ($arch) {
  "AMD64" { $archTag = "x86_64" }
  "ARM64" { $archTag = "aarch64" }
  default { Write-Err "Unsupported architecture: $arch" }
}
$target = "$archTag-pc-windows-msvc"

# Resolve tag: `latest.json` is published to the bucket by release.yml after
# every non-prerelease ship. Shape: {"tag":"v0.1.0",...}. No GitHub API auth
# required — works whether the source repo is public or private.
if ($Version -eq "latest") {
  $manifestUrl = "$DownloadBase/latest.json"
  try {
    $rel = Invoke-RestMethod -Uri $manifestUrl -Headers @{ "User-Agent" = "nit-installer" }
    $tag = $rel.tag
  } catch {
    Write-Err "Failed to fetch $manifestUrl (no latest release published yet?)"
  }
  if (-not $tag) { Write-Err "Could not parse 'tag' from $manifestUrl." }
} else {
  $tag = $Version
}

if ($tag -cnotmatch '^v[0-9]+\.[0-9]+\.[0-9]+(-[A-Za-z0-9.-]+)?$') {
  Write-Err "Invalid release tag."
}
$InstallDir = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($InstallDir)

$asset    = "nit-$tag-$target.zip"
$assetUrl = "$DownloadBase/$tag/$asset"
$sumsUrl  = "$DownloadBase/$tag/SHA256SUMS"

Write-Info "Tag:           $tag"
Write-Info "Target:        $target"
Write-Info "Download base: $DownloadBase"
Write-Info "Install dir:   $InstallDir"

$tmp = New-Item -ItemType Directory -Force -Path (Join-Path $env:TEMP ("nit-install-" + [System.Guid]::NewGuid()))
try {
  $archivePath = Join-Path $tmp.FullName $asset
  Write-Info "Downloading $asset..."
  Invoke-WebRequest -Uri $assetUrl -OutFile $archivePath -UseBasicParsing

  $sumsPath = Join-Path $tmp.FullName "SHA256SUMS"
  Invoke-WebRequest -Uri $sumsUrl -OutFile $sumsPath -UseBasicParsing
  $entries = @(Get-Content -LiteralPath $sumsPath | Where-Object { $_ -cmatch "^[a-fA-F0-9]{64} +$([regex]::Escape($asset))$" })
  if ($entries.Count -ne 1) { Write-Err "Expected one checksum for $asset." }
  Write-Info "Verifying checksum..."
  $expected = ($entries[0] -split '\s+')[0]
  # Windows PowerShell started from pwsh can inherit module paths that
  # omit Get-FileHash. Stream the archive through the built-in .NET API.
  $sha256 = [System.Security.Cryptography.SHA256]::Create()
  try {
    $stream = [System.IO.File]::OpenRead($archivePath)
    try {
      $actual = [System.BitConverter]::ToString($sha256.ComputeHash($stream)).Replace("-", "")
    } finally { $stream.Dispose() }
  } finally { $sha256.Dispose() }
  if ($actual -ne $expected) {
    Write-Err "Checksum mismatch for ${asset}: expected $expected, got $actual"
  }

  Write-Info "Extracting..."
  $extractRoot = Join-Path $tmp.FullName "extract"
  # A child Windows PowerShell can inherit a newer Archive module from
  # pwsh. Use the common two-argument API and a fresh destination.
  Add-Type -AssemblyName System.IO.Compression.FileSystem
  [System.IO.Compression.ZipFile]::ExtractToDirectory($archivePath, $extractRoot)
  $payload = Join-Path $extractRoot "nit-$tag-$target"
  if (-not (Test-Path -LiteralPath $payload)) { Write-Err "Unexpected archive layout: $payload not found" }

  New-Item -ItemType Directory -Force -Path $InstallDir | Out-Null
  $binaries = @("nit-mcp-server.exe", "nit.exe")
  foreach ($name in $binaries) {
    if (-not (Test-Path -LiteralPath (Join-Path $payload $name) -PathType Leaf)) {
      Write-Err "Missing $name in archive."
    }
    $dest = Join-Path $InstallDir $name
    if (Test-Path -LiteralPath $dest -PathType Container) { Write-Err "Invalid executable path $dest." }
  }

  # Windows can rename a running executable but cannot overwrite it.
  # Keep both backups until the whole pair has been installed.
  $backups = @{}
  try {
    foreach ($name in $binaries) {
      $dest = Join-Path $InstallDir $name
      $previous = $null
      if (Test-Path -LiteralPath $dest -PathType Leaf) {
        $previous = "$dest.$($tmp.Name).old"
        Move-Item -LiteralPath $dest -Destination $previous
      }
      # Track this destination before copying, including partial writes.
      $backups[$dest] = $previous
      Copy-Item -LiteralPath (Join-Path $payload $name) -Destination $dest
    }
  } catch {
    foreach ($dest in $backups.Keys) {
      $previous = $backups[$dest]
      try {
        if (Test-Path -LiteralPath $dest -PathType Leaf) { Remove-Item -LiteralPath $dest -Force }
        if ($previous) { Move-Item -LiteralPath $previous -Destination $dest }
      } catch {
        Write-Warning "Could not roll back $dest. $($_.Exception.Message)"
        if ($previous) { Write-Warning "Previous version saved at $previous." }
      }
    }
    throw
  }
  foreach ($previous in $backups.Values) {
    if ($previous) {
      try { Remove-Item -LiteralPath $previous }
      catch { Write-Info "After the old process exits, you can remove $previous." }
    }
  }

  Write-Info "Installed:"
  Write-Info "  $InstallDir\nit.exe"
  Write-Info "  $InstallDir\nit-mcp-server.exe"

  # PATH update (User scope).
  if ($env:NIT_NO_MODIFY_PATH -ne "1") {
    $userPath = [Environment]::GetEnvironmentVariable("Path", "User")
    if (-not ($userPath -split ";" | Where-Object { $_ -eq $InstallDir })) {
      $newPath = if ([string]::IsNullOrEmpty($userPath)) { $InstallDir } else { "$userPath;$InstallDir" }
      [Environment]::SetEnvironmentVariable("Path", $newPath, "User")
      Write-Info "Added $InstallDir to your User PATH (open a new shell to pick it up)."
    }
  }

  $verify = (Join-Path $InstallDir "nit.exe").Replace("'", "''")
  Write-Host "Done. Run & '$verify' --version to verify." -ForegroundColor Green
}
finally {
  Remove-Item -Recurse -Force -LiteralPath $tmp.FullName -ErrorAction SilentlyContinue
}
}
