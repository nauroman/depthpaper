# Downloads ONNX Runtime (DirectML build) and DirectML from NuGet into ./runtime.
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'

$root = Split-Path -Parent $PSScriptRoot
$out = Join-Path $root 'runtime'
New-Item -ItemType Directory -Force $out | Out-Null

$packages = @(
    @{ Id = 'microsoft.ml.onnxruntime.directml'; Ver = '1.24.4'; Files = @('runtimes/win-x64/native/onnxruntime.dll', 'LICENSE', 'ThirdPartyNotices.txt') },
    @{ Id = 'microsoft.ai.directml'; Ver = '1.15.4'; Files = @('bin/x64-win/DirectML.dll', 'LICENSE.txt') }
)

Add-Type -AssemblyName System.IO.Compression.FileSystem
foreach ($p in $packages) {
    $tmp = Join-Path ([IO.Path]::GetTempPath()) "$($p.Id).$($p.Ver).$([guid]::NewGuid().ToString('N')).nupkg"
    try {
        Invoke-WebRequest -Uri "https://api.nuget.org/v3-flatcontainer/$($p.Id)/$($p.Ver)/$($p.Id).$($p.Ver).nupkg" -OutFile $tmp
        $sig = & dotnet nuget verify $tmp --all 2>&1
        if ($LASTEXITCODE -ne 0) { throw "NuGet signature check failed for $($p.Id): $sig" }
        $zip = [IO.Compression.ZipFile]::OpenRead($tmp)
        try {
            foreach ($f in $p.Files) {
                $e = $zip.GetEntry($f)
                if (-not $e) { "missing in package: $f"; continue }
                $name = Split-Path $f -Leaf
                if ($name -notlike '*.dll') { $name = "$($p.Id)-$name" }
                [IO.Compression.ZipFileExtensions]::ExtractToFile($e, (Join-Path $out $name), $true)
                "ok $name  $([math]::Round($e.Length/1MB,1)) MB"
            }
        } finally { $zip.Dispose() }
    } finally { if (Test-Path $tmp) { Remove-Item $tmp -Force } }
}
