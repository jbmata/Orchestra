param([Parameter(Mandatory = $true)][ValidateSet('codex', 'claude', 'gemini')][string]$Provider)
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
[Console]::OutputEncoding = New-Object System.Text.UTF8Encoding($false)
$OutputEncoding = [Console]::OutputEncoding
[Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12

function Update-ProcessPath {
    $paths = @([Environment]::GetEnvironmentVariable('Path', 'Machine'),
        [Environment]::GetEnvironmentVariable('Path', 'User'), $env:Path,
        (Join-Path $env:USERPROFILE '.local/bin'), (Join-Path $env:APPDATA 'npm'))
    $env:Path = [Environment]::ExpandEnvironmentVariables(($paths -join ';'))
}

function Invoke-Native([string]$Program, [string[]]$Arguments) {
    # Windows PowerShell treats native stderr as an error even when the command succeeds.
    $savedPreference = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    try { & $Program @Arguments; $nativeExit = $LASTEXITCODE }
    finally { $ErrorActionPreference = $savedPreference }
    if ($nativeExit -ne 0) { throw "El instalador termino con codigo $nativeExit ($Program)." }
}

try {
    Update-ProcessPath
    if ($Provider -eq 'gemini') {
        $node = Get-Command node.exe -CommandType Application -ErrorAction SilentlyContinue
        $major = 0
        if ($node) {
            $version = & $node.Source --version
            if ($LASTEXITCODE -eq 0 -and $version -match '^v(\d+)\.') { $major = [int]$Matches[1] }
        }
        if ($major -lt 20) {
            Write-Output 'Gemini necesita Node.js 20 o posterior. Instalando Node.js LTS con WinGet...'
            $winget = Get-Command winget.exe -CommandType Application -ErrorAction SilentlyContinue
            if (-not $winget) { throw 'No se encontro WinGet. Instala Node.js LTS desde https://nodejs.org y vuelve a pulsar Instalar.' }
            Invoke-Native $winget.Source @('install', '--id', 'OpenJS.NodeJS.LTS', '--exact', '--source', 'winget',
                '--accept-package-agreements', '--accept-source-agreements', '--disable-interactivity')
            Update-ProcessPath
            $node = Get-Command node.exe -CommandType Application -ErrorAction Stop
            $version = & $node.Source --version
            if ($LASTEXITCODE -ne 0 -or $version -notmatch '^v(\d+)\.' -or [int]$Matches[1] -lt 20) {
                throw 'Node.js sigue sin estar disponible con una version compatible. Reabre Orchestra y vuelve a intentarlo.'
            }
        }
        $npm = Get-Command npm.cmd -CommandType Application -ErrorAction Stop
        Write-Output 'Instalando el paquete oficial @google/gemini-cli...'
        Invoke-Native $npm.Source @('install', '-g', '@google/gemini-cli', '--registry=https://registry.npmjs.org')
    } else {
        $url = if ($Provider -eq 'codex') { 'https://chatgpt.com/codex/install.ps1' } else { 'https://claude.ai/install.ps1' }
        $download = Join-Path ([IO.Path]::GetTempPath()) ('orchestra-install-' + [Guid]::NewGuid().ToString('N') + '.ps1')
        try {
            Write-Output "Descargando el instalador oficial de $Provider desde $url ..."
            Invoke-WebRequest -UseBasicParsing -Uri $url -OutFile $download -TimeoutSec 90
            Invoke-Native (Join-Path $PSHOME 'powershell.exe') @('-NoProfile', '-NonInteractive', '-ExecutionPolicy', 'Bypass', '-File', $download)
        } finally {
            if (Test-Path -LiteralPath $download) { Remove-Item -LiteralPath $download -Force }
        }
    }
    Update-ProcessPath
    $cli = Get-Command $Provider -CommandType Application -ErrorAction Stop
    Write-Output "Comprobando $Provider --version..."
    Invoke-Native $cli.Source @('--version')
    Write-Output 'Instalacion verificada. Inicia sesion con el boton Login del proveedor.'
    exit 0
} catch {
    [Console]::Error.WriteLine($_.Exception.Message)
    exit 1
}
