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
    function Expand-Archive { throw 'Expand-Archive incompatible with this host' }
    function Get-FileHash { throw 'Get-FileHash unavailable in this host' }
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
        $sha = [System.Security.Cryptography.SHA256]::Create()
        try {
            $bytes = $sha.ComputeHash([System.IO.File]::ReadAllBytes($archive))
            $sum = -join ($bytes | ForEach-Object { $_.ToString('x2') })
        } finally { $sha.Dispose() }
        Set-Content -LiteralPath (Join-Path $root.FullName 'SHA256SUMS') -Value "$sum  $asset"
        # Information records preserve the original text. Out-String wraps
        # the path to the host's console width on Windows PowerShell.
        $log = (Invoke-Expression $installer 6>&1 | ForEach-Object { $_.ToString() }) -join "`n"
        $expected = (Join-Path $env:NIT_INSTALL_DIR 'nit.exe').Replace("'", "''")
        if (-not $log.Contains("Run & '$expected' --version")) { throw "Missing verification command. $log" }
        if ($ProgressPreference -ne 'Continue') { throw 'Installer changed caller preferences' }
        foreach ($exe in 'nit.exe','nit-mcp-server.exe') {
            $dest = Join-Path $env:NIT_INSTALL_DIR $exe
            if ((Get-Content -LiteralPath $dest) -ne $cpu) { throw "Wrong binary in $dest" }
        }
    }
    $cli = Join-Path $env:NIT_INSTALL_DIR 'nit.exe'
    $server = Join-Path $env:NIT_INSTALL_DIR 'nit-mcp-server.exe'
    Set-Content -LiteralPath $server -Value 'previous server'
    Remove-Item -LiteralPath $cli
    New-Item -ItemType Directory -Path $cli | Out-Null
    try {
        Invoke-Expression $installer
        throw 'Directory accepted as a CLI destination'
    } catch {
        if ($_.Exception.Message -notlike '*Invalid executable path*') { throw }
    }
    if ((Get-Content -LiteralPath $server) -ne 'previous server') { throw 'Server changed before validation' }
    Remove-Item -LiteralPath $cli

    # Simulate a failed CLI write after bytes have reached both destinations.
    function Copy-Item($LiteralPath, $Destination) {
        Microsoft.PowerShell.Management\Copy-Item -LiteralPath $LiteralPath -Destination $Destination
        if ($Destination -eq $cli) {
            if ((Get-Content -LiteralPath $server) -ne $cpu) { throw 'Server was not installed first' }
            throw 'Injected CLI write failure'
        }
    }
    foreach ($existing in $true, $false) {
        if ($existing) {
            Set-Content -LiteralPath $cli -Value 'previous CLI'
        } else {
            Remove-Item -LiteralPath $cli, $server
        }
        try {
            Invoke-Expression $installer
            throw 'CLI write failure was ignored'
        } catch {
            if ($_.Exception.Message -ne 'Injected CLI write failure') { throw }
        }
        if ($existing) {
            if ((Get-Content -LiteralPath $server) -ne 'previous server') { throw 'Server rollback failed' }
            if ((Get-Content -LiteralPath $cli) -ne 'previous CLI') { throw 'CLI rollback failed' }
        } elseif ((Test-Path -LiteralPath $cli) -or (Test-Path -LiteralPath $server)) {
            throw 'Failed first install left executable files behind'
        }
        if (Get-ChildItem -LiteralPath $env:NIT_INSTALL_DIR -Filter '*.old') { throw 'Leaked backups' }
    }
    Remove-Item Function:Copy-Item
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
