param([switch]$Release)
$ErrorActionPreference = 'Stop'
$projectRoot = Split-Path -Parent $PSScriptRoot
$output = Join-Path $projectRoot 'dist/Orchestra'
$netDir = Join-Path $env:WINDIR 'Microsoft.NET/Framework64/v4.0.30319'
$compiler = Join-Path $netDir 'csc.exe'
$wpfDir = Join-Path $netDir 'WPF'
if (-not (Test-Path -LiteralPath $compiler)) { throw 'Se necesita .NET Framework 4.x para compilar la interfaz de Windows.' }
if (-not (Test-Path -LiteralPath (Join-Path $wpfDir 'PresentationFramework.dll'))) { throw 'Se necesita WPF de .NET Framework 4.x para compilar la interfaz de Windows.' }
Push-Location $projectRoot
try {
    $cargoArgs = @('+stable-x86_64-pc-windows-gnu', 'build', '-p', 'orchestra-cli', '--offline')
    $profile = 'debug'
    if ($Release) { $cargoArgs += '--release'; $profile = 'release' }
    & cargo @cargoArgs
    if ($LASTEXITCODE -ne 0) { throw 'No se pudo compilar la CLI de Orchestra.' }
    New-Item -ItemType Directory -Force -Path $output | Out-Null
    $iconPath = Join-Path $PSScriptRoot 'assets/orchestra.ico'
    $iconArgs = @()
    if (Test-Path -LiteralPath $iconPath) { $iconArgs += "/win32icon:$iconPath" }
    & $compiler /nologo /codepage:65001 /target:winexe /platform:anycpu /optimize+ `
        @iconArgs `
        "/out:$output/Orchestra-Desktop.exe" `
        "/r:$wpfDir/PresentationFramework.dll" `
        "/r:$wpfDir/PresentationCore.dll" `
        "/r:$wpfDir/WindowsBase.dll" `
        "/r:$netDir/System.Xaml.dll" `
        /r:System.Web.Extensions.dll `
        (Join-Path $PSScriptRoot 'OrchestraGui.cs') (Join-Path $PSScriptRoot 'PlanMapView.cs')
    if ($LASTEXITCODE -ne 0) { throw 'No se pudo compilar la interfaz de Windows.' }
    $oldPdfRenderer = Join-Path $output 'Orchestra-PdfRenderer.exe'
    if (Test-Path -LiteralPath $oldPdfRenderer) { Remove-Item -LiteralPath $oldPdfRenderer -Force }
    Copy-Item -LiteralPath (Join-Path $projectRoot "target/$profile/orchestra.exe") -Destination (Join-Path $output 'orchestra.exe') -Force
    Copy-Item -LiteralPath (Join-Path $projectRoot 'LICENSE'), (Join-Path $projectRoot 'NOTICE') -Destination $output -Force
    Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'LEEME.txt') -Destination $output -Force
    Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'Install-Provider.ps1') -Destination $output -Force
    Write-Output (Join-Path $output 'Orchestra-Desktop.exe')
} finally { Pop-Location }
