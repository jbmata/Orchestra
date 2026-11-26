param([Parameter(Mandatory = $true)][ValidateSet('codex', 'claude', 'antigravity')][string]$Provider)
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
[Console]::OutputEncoding = New-Object System.Text.UTF8Encoding($false)
$OutputEncoding = [Console]::OutputEncoding
[Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12

function Update-ProcessPath {
    $raw = @([Environment]::GetEnvironmentVariable('Path', 'Machine'),
        [Environment]::GetEnvironmentVariable('Path', 'User'), $env:Path,
        (Join-Path $env:USERPROFILE '.local/bin'), (Join-Path $env:APPDATA 'npm'),
        (Join-Path $env:LOCALAPPDATA 'agy/bin')) -join ';'
    $seen = New-Object 'System.Collections.Generic.HashSet[string]' ([StringComparer]::OrdinalIgnoreCase)
    $clean = New-Object 'System.Collections.Generic.List[string]'
    foreach ($entry in ([Environment]::ExpandEnvironmentVariables($raw) -split ';')) {
        $trimmed = $entry.Trim()
        if ($trimmed.Length -gt 0 -and $seen.Add($trimmed)) { $clean.Add($trimmed) }
    }
    $env:Path = ($clean -join ';')
}

function Resolve-AppPath([string]$Name, [bool]$Required = $false) {
    # Get-Command can return multiple matches (e.g. npm installs both tool.cmd and a POSIX tool shim).
    # Pick a single executable path, preferring .exe -> .cmd -> .bat -> .com -> anything else.
    $matches = @(Get-Command $Name -CommandType Application -ErrorAction SilentlyContinue)
    $sources = @($matches | ForEach-Object { $_.Source } | Where-Object { -not [string]::IsNullOrWhiteSpace($_) })
    if ($sources.Count -eq 0) {
        if ($Required) { throw "No se encontro el ejecutable '$Name' en PATH." }
        return $null
    }
    foreach ($ext in @('.exe', '.cmd', '.bat', '.com')) {
        foreach ($src in $sources) {
            if ($src.EndsWith($ext, [StringComparison]::OrdinalIgnoreCase)) { return [string]$src }
        }
    }
    return [string]$sources[0]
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
    $url = switch ($Provider) {
        'codex' { 'https://chatgpt.com/codex/install.ps1' }
        'claude' { 'https://claude.ai/install.ps1' }
        'antigravity' { 'https://antigravity.google/cli/install.ps1' }
    }
    $download = Join-Path ([IO.Path]::GetTempPath()) ('orchestra-install-' + [Guid]::NewGuid().ToString('N') + '.ps1')
    try {
        Write-Output "Descargando el instalador oficial de $Provider desde $url ..."
        Invoke-WebRequest -UseBasicParsing -Uri $url -OutFile $download -TimeoutSec 90
        Invoke-Native (Join-Path $PSHOME 'powershell.exe') @('-NoProfile', '-NonInteractive', '-ExecutionPolicy', 'Bypass', '-File', $download)
    } finally {
        if (Test-Path -LiteralPath $download) { Remove-Item -LiteralPath $download -Force }
    }
    Update-ProcessPath
    # Antigravity CLI installs its binary as `agy`.
    $cliName = if ($Provider -eq 'antigravity') { 'agy' } else { $Provider }
    $cli = Resolve-AppPath $cliName $true
    Write-Output "Comprobando $cliName --version..."
    Invoke-Native $cli @('--version')
    Write-Output 'Instalacion verificada. Inicia sesion con el boton Login del proveedor.'
    exit 0
} catch {
    [Console]::Error.WriteLine($_.Exception.Message)
    exit 1
}
