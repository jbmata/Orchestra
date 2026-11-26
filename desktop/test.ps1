$ErrorActionPreference = 'Stop'
$projectRoot = Split-Path -Parent $PSScriptRoot
$netDir = Join-Path $env:WINDIR 'Microsoft.NET/Framework64/v4.0.30319'
$compiler = Join-Path $netDir 'csc.exe'
$wpfDir = Join-Path $netDir 'WPF'
$testExecutable = Join-Path $projectRoot ('target/Orchestra-GuiTests-' + [Guid]::NewGuid().ToString('N') + '.exe')
New-Item -ItemType Directory -Force -Path (Join-Path $projectRoot 'target') | Out-Null
Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'Install-Provider.ps1') -Destination (Join-Path $projectRoot 'target/Install-Provider.ps1') -Force
& $compiler /nologo /codepage:65001 /target:exe /main:GuiTests "/out:$testExecutable" `
    "/r:$wpfDir/PresentationFramework.dll" `
    "/r:$wpfDir/PresentationCore.dll" `
    "/r:$wpfDir/WindowsBase.dll" `
    "/r:$netDir/System.Xaml.dll" `
    /r:System.Web.Extensions.dll `
    (Join-Path $PSScriptRoot 'OrchestraGui.cs') (Join-Path $PSScriptRoot 'PlanMapView.cs') `
    (Join-Path $PSScriptRoot 'GuiTests.cs')
if ($LASTEXITCODE -ne 0) { throw 'No se pudieron compilar las pruebas de interfaz.' }
Push-Location $projectRoot
try {
    & $testExecutable
    if ($LASTEXITCODE -ne 0) { throw 'Fallaron las pruebas de interfaz.' }
    & (Join-Path $PSScriptRoot 'Test-Installers.ps1')
} finally { Pop-Location; Remove-Item -LiteralPath $testExecutable -Force }
