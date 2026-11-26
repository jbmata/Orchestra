param([string]$Case)
$ErrorActionPreference = 'Stop'
$installer = Join-Path $PSScriptRoot 'Install-Provider.ps1'

if ($Case) {
    # Substitute only external effects; execute the production installer script unchanged.
    function Get-Command {
        param($Name, $CommandType, $ErrorAction)
        # Antigravity installs its binary as agy: looking for 'antigravity' must fail.
        if ($Case -eq 'antigravity' -and $Name -ne 'agy') { return $null }
        if ($Case -eq 'multi-shim') {
            return @(@{ Source = 'fixture-posix-shim' }, @{ Source = 'fixture-cli.cmd' })
        }
        return @{ Source = 'fixture-cli' }
    }
    function fixture-cli {
        if (($args -join ' ') -ne '--version') { throw 'Missing CLI version check' }
        $global:LASTEXITCODE = if ($Case -eq 'verify-fails') { 9 } else { 0 }
        'version fixture'
    }
    function fixture-cli.cmd {
        if (($args -join ' ') -ne '--version') { throw 'Missing CLI version check' }
        $global:LASTEXITCODE = 0
        'version cmd shim fixture'
    }
    function fixture-posix-shim { throw 'Should prefer .cmd over extensionless POSIX shim' }
    function Invoke-WebRequest {
        param($Uri, $OutFile, $TimeoutSec, [switch]$UseBasicParsing)
        $expected = if ($Case -eq 'claude') { 'https://claude.ai/install.ps1' }
            elseif ($Case -eq 'antigravity') { 'https://antigravity.google/cli/install.ps1' }
            else { 'https://chatgpt.com/codex/install.ps1' }
        if ($Uri -ne $expected) { throw 'Unexpected installer URL' }
        if ($Case -eq 'download-fails') { throw 'download fixture failed' }
        $code = if ($Case -eq 'native-fails') { 7 } else { 0 }
        [IO.File]::WriteAllText($OutFile, "[Console]::Error.WriteLine('native fixture stderr'); exit $code")
    }
    # Gemini was removed from the app: the installer must refuse it.
    $provider = if ($Case -eq 'gemini') { 'gemini' }
        elseif ($Case -eq 'claude') { 'claude' } elseif ($Case -eq 'antigravity') { 'antigravity' } else { 'codex' }
    & $installer -Provider $provider
    exit $LASTEXITCODE
}

$cases = @(
    @('codex', 0, 'Instalacion verificada'),
    @('claude', 0, 'Instalacion verificada'),
    @('gemini', 1, 'Provider'),
    @('antigravity', 0, 'Comprobando agy --version'),
    @('multi-shim', 0, 'version cmd shim fixture'),
    @('native-fails', 1, 'codigo 7'),
    @('download-fails', 1, 'download fixture failed'),
    @('verify-fails', 1, 'codigo 9')
)
foreach ($test in $cases) {
    $savedPreference = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    try {
        $output = & (Join-Path $PSHOME 'powershell.exe') -NoProfile -ExecutionPolicy Bypass -File $PSCommandPath -Case $test[0] 2>&1
        $testExit = $LASTEXITCODE
    } finally { $ErrorActionPreference = $savedPreference }
    if ($testExit -ne $test[1] -or ($output | Out-String) -notmatch [regex]::Escape($test[2])) {
        throw "Installer test $($test[0]) failed (exit $testExit): $($output | Out-String)"
    }
    Write-Output "PASS: Installer $($test[0])"
}
exit 0
