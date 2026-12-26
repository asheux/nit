# Mock network requests. All executables and archive contents are test text.
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'Continue'
$root = New-Item -ItemType Directory -Path (Join-Path $env:TEMP ([guid]::NewGuid()))
try {
    $env:USERPROFILE = $root.FullName
    $env:TEMP = $root.FullName
    $env:NIT_NO_MODIFY_PATH = '1'
    $env:NIT_VERSION = 'latest'
    $env:NIT_DOWNLOAD_BASE = 'https://fixture.invalid'
    $env:NIT_INSTALL_DIR = Join-Path $root.FullName "Robin's nit bin"
    $installer = Get-Content -Raw -LiteralPath ./install.ps1
    $tag = 'v99.88.77'
    function Invoke-RestMethod($Uri, $Headers) {
        if ($Uri -ne "$env:NIT_DOWNLOAD_BASE/latest.json") { throw "Unexpected manifest $Uri" }
        return @{tag = 'v99.88.77'}
    }
    function Invoke-WebRequest($Uri, $OutFile, [switch]$UseBasicParsing) {
        if ($ProgressPreference -ne 'SilentlyContinue') { throw 'Progress is enabled' }
        if ($Uri -ne "$env:NIT_DOWNLOAD_BASE/$tag/$asset" -and
            $Uri -ne "$env:NIT_DOWNLOAD_BASE/$tag/SHA256SUMS") { throw "Unexpected download $Uri" }
        Copy-Item -LiteralPath (Join-Path $root.FullName (Split-Path $Uri -Leaf)) -Destination $OutFile
    }

    foreach ($arch in 'AMD64', 'ARM64') {
        $env:PROCESSOR_ARCHITECTURE = $arch
        $env:PROCESSOR_ARCHITEW6432 = $null
        $cpu = if ($arch -eq 'AMD64') { 'x86_64' } else { 'aarch64' }
        $name = "nit-$tag-$cpu-pc-windows-msvc"
        $asset = "$name.zip"
        $payloadPath = New-Item -ItemType Directory -Path (Join-Path $root.FullName $name)
        foreach ($exe in 'nit.exe','nit-mcp-server.exe') {
            Set-Content -LiteralPath (Join-Path $payloadPath.FullName $exe) -Value $cpu
        }
        $archive = Join-Path $root.FullName $asset
        Compress-Archive -LiteralPath $payloadPath.FullName -DestinationPath $archive
        $sum = (Get-FileHash -LiteralPath $archive).Hash
        Set-Content -LiteralPath (Join-Path $root.FullName 'SHA256SUMS') -Value "$sum  $asset"
        $log = Invoke-Expression $installer 6>&1 | Out-String
        if ($log -notmatch "Robin''s nit bin.*nit.exe' --version") { throw "Missing verification command. $log" }
        if ($ProgressPreference -ne 'Continue') { throw 'Installer changed caller preferences' }
        foreach ($exe in 'nit.exe','nit-mcp-server.exe') {
            $dest = Join-Path $env:NIT_INSTALL_DIR $exe
            if ((Get-Content -LiteralPath $dest) -ne $cpu) { throw "Wrong binary in $dest" }
        }
    }
    Set-Content -LiteralPath $archive -Value 'corrupt'
    try {
        Invoke-Expression $installer
        throw 'Checksum failure was ignored'
    } catch {
        if ($_.Exception.Message -notlike '*Checksum mismatch*') { throw }
    }
    if (Get-ChildItem -LiteralPath $root.FullName -Filter 'nit-install-*') { throw 'Leaked temp directory' }
} finally {
    Remove-Item -LiteralPath $root.FullName -Recurse -Force
}
