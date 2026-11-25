param([string]$Case)
$ErrorActionPreference = 'Stop'
$installer = Join-Path $PSScriptRoot 'Install-Provider.ps1'

if ($Case) {
    # Substitute only external effects; execute the production installer script unchanged.
    $global:nodeReady = $Case -notin @('node-missing', 'winget-missing')
    function Get-Command {
        param($Name, $CommandType, $ErrorAction)
        switch ($Name) {
            'node.exe' { if ($global:nodeReady) { return @{ Source = 'fixture-node' } }; return $null }
            'npm.cmd' { return @{ Source = 'fixture-npm' } }
            'winget.exe' { if ($Case -ne 'winget-missing') { return @{ Source = 'fixture-winget' } }; return $null }
            default { return @{ Source = 'fixture-cli' } }
        }
    }
    function fixture-node { $global:LASTEXITCODE = 0; 'v26.0.0' }
    function fixture-npm {
        if (($args -join ' ') -ne 'install -g @google/gemini-cli --registry=https://registry.npmjs.org') {
            throw 'Unexpected npm command'
        }
        $global:LASTEXITCODE = if ($Case -eq 'npm-fails') { 7 } else { 0 }
        'npm fixture'
    }
    function fixture-winget {
        if (($args -join ' ') -ne 'install --id OpenJS.NodeJS.LTS --exact --source winget --accept-package-agreements --accept-source-agreements --disable-interactivity') {
            throw 'Unexpected WinGet command'
        }
        $global:nodeReady = $true
        $global:LASTEXITCODE = 0
        'winget fixture'
    }
    function fixture-cli {
        if (($args -join ' ') -ne '--version') { throw 'Missing CLI version check' }
        $global:LASTEXITCODE = if ($Case -eq 'verify-fails') { 9 } else { 0 }
        'version fixture'
    }
    function Invoke-WebRequest {
        param($Uri, $OutFile, $TimeoutSec, [switch]$UseBasicParsing)
        $expected = if ($Case -eq 'claude') { 'https://claude.ai/install.ps1' } else { 'https://chatgpt.com/codex/install.ps1' }
        if ($Uri -ne $expected) { throw 'Unexpected installer URL' }
        if ($Case -eq 'download-fails') { throw 'download fixture failed' }
        $code = if ($Case -eq 'native-fails') { 7 } else { 0 }
        [IO.File]::WriteAllText($OutFile, "[Console]::Error.WriteLine('native fixture stderr'); exit $code")
    }
    $provider = if ($Case -in @('gemini', 'npm-fails', 'node-missing', 'winget-missing')) { 'gemini' }
        elseif ($Case -eq 'claude') { 'claude' } else { 'codex' }
    & $installer -Provider $provider
    exit $LASTEXITCODE
}

$cases = @(
    @('codex', 0, 'Instalacion verificada'),
    @('claude', 0, 'Instalacion verificada'),
    @('gemini', 0, 'Instalacion verificada'),
    @('node-missing', 0, 'winget fixture'),
    @('winget-missing', 1, 'No se encontro WinGet'),
    @('npm-fails', 1, 'codigo 7'),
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
