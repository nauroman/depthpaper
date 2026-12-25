<#
Builds the package for the Microsoft Store: the program, its neural networks, ONNX Runtime and
the Visual C++ runtime, so that it needs no internet connection.

  .\packaging\build-store.ps1              dist\DepthPaper_<version>_x64.msix, unsigned: the Store signs it
  .\packaging\build-store.ps1 -LayoutOnly  only dist\layout, to try it on this PC (developer mode):
                                           Add-AppxPackage -Register dist\layout\AppxManifest.xml

Needs Rust, Visual Studio with C++, the Windows SDK, and the files of scripts\fetch-*.ps1.
#>
[CmdletBinding()]
param(
    [switch]$LayoutOnly,
    # For trying an update; the default is the version in Cargo.toml.
    [version]$Version
)

$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot -Parent
$dist = Join-Path $root 'dist'
$layout = Join-Path $dist 'layout'

if (!$Version) {
    $line = Select-String -LiteralPath (Join-Path $root 'Cargo.toml') -Pattern '^version = "(\d+\.\d+\.\d+)"' | Select-Object -First 1
    $Version = "$($line.Matches[0].Groups[1].Value).0"
}
if ($Version.Revision -ne 0) { throw 'The Store wants a version of four parts that ends in .0.' }

function Invoke-Tool([string]$Tool, [string[]]$Arguments) {
    $out = & $Tool @Arguments 2>&1
    if ($LASTEXITCODE) { throw "$(Split-Path $Tool -Leaf) failed:`n$($out -join "`n")" }
}

# A folder of its own, so that a running copy in target\release does not get in the way.
$build = Join-Path $root 'target\store'
$env:CARGO_TARGET_DIR = $build
try {
    Push-Location $root
    & cargo build --release --locked
    if ($LASTEXITCODE) { throw 'cargo build failed.' }
}
finally {
    Pop-Location
    Remove-Item Env:CARGO_TARGET_DIR
}

if (Test-Path -LiteralPath $layout) { Remove-Item -LiteralPath $layout -Recurse -Force }
foreach ($d in 'models', 'runtime', 'licenses') { $null = New-Item -ItemType Directory -Force (Join-Path $layout $d) }
Copy-Item (Join-Path $build 'release\DepthPaper.exe'), (Join-Path $build 'release\depthpaper-engine.exe') $layout
Copy-Item (Join-Path $root 'LICENSE') (Join-Path $layout 'LICENSE.txt')
Copy-Item (Join-Path $root 'licenses\*') (Join-Path $layout 'licenses')
Copy-Item (Join-Path $PSScriptRoot 'Assets') $layout -Recurse

# Only the networks the program uses, and only the files scripts\fetch-*.ps1 has checked.
$models = 'da-v3-mono-large_fp16_opset21_optimized.onnx', 'lama_fp32.onnx', 'face_detection_yunet_2023mar.onnx', 'face_landmarks.onnx'
foreach ($m in $models) { Copy-Item (Join-Path $root "models\$m") (Join-Path $layout 'models') }
Copy-Item (Join-Path $root 'runtime\*.dll') (Join-Path $layout 'runtime')

# The Visual C++ runtime next to the program: a PC may not have it.
$vswhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio\Installer\vswhere.exe'
$vs = & $vswhere -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
$crt = Get-ChildItem (Join-Path $vs 'VC\Redist\MSVC\*\x64\Microsoft.VC*.CRT') -Directory |
    Sort-Object { [version]$_.Parent.Parent.Name } | Select-Object -Last 1
foreach ($f in 'vcruntime140.dll', 'vcruntime140_1.dll', 'msvcp140.dll', 'msvcp140_1.dll') {
    Copy-Item (Join-Path $crt.FullName $f) $layout
}

$id = Get-Content -Raw (Join-Path $PSScriptRoot 'StoreIdentity.json') | ConvertFrom-Json
$manifest = (Get-Content -Raw (Join-Path $PSScriptRoot 'AppxManifest.xml')).
    Replace('{{IDENTITY_NAME}}', $id.identityName).
    Replace('{{PUBLISHER}}', $id.publisher).
    Replace('{{PUBLISHER_DISPLAY_NAME}}', $id.publisherDisplayName).
    Replace('{{VERSION}}', "$Version")
[IO.File]::WriteAllText((Join-Path $layout 'AppxManifest.xml'), $manifest)

$sdk = Get-ChildItem (Join-Path ${env:ProgramFiles(x86)} 'Windows Kits\10\bin\10.*\x64\makeappx.exe') |
    Sort-Object { [version]$_.Directory.Parent.Name } | Select-Object -Last 1
if (!$sdk) { throw 'Install the Windows SDK.' }

# The index of the icon sizes. All of them stay in this one package.
$config = Join-Path $dist 'priconfig.xml'
Invoke-Tool (Join-Path $sdk.Directory 'makepri.exe') 'createconfig', '/cf', $config, '/dq', 'en-US', '/o'
[xml]$xml = Get-Content -Raw $config
$null = $xml.DocumentElement.RemoveChild($xml.resources.packaging)
$xml.Save($config)
Invoke-Tool (Join-Path $sdk.Directory 'makepri.exe') 'new', '/pr', $layout, '/cf', $config, '/of', (Join-Path $layout 'resources.pri'), '/o'
Remove-Item -LiteralPath $config

if ($LayoutOnly) {
    "Ready: $layout ($Version)"
    return
}
$package = Join-Path $dist "DepthPaper_${Version}_x64.msix"
Invoke-Tool $sdk.FullName 'pack', '/d', $layout, '/p', $package, '/o'
Get-FileHash -Algorithm SHA256 -LiteralPath $package | Format-List Path, Hash
"{0:N0} MB" -f ((Get-Item -LiteralPath $package).Length / 1MB)
