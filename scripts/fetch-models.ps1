# Downloads the neural network models used by DepthPaper into ./models.
# Every file is pinned to an exact repository revision and checked by SHA-256.
param([string]$Only = '*')  # e.g. face*: only the small networks, enough for the tests

$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'

$root = Split-Path -Parent $PSScriptRoot
$dir = Join-Path $root 'models'
New-Item -ItemType Directory -Force $dir | Out-Null

$models = @(
    @{ # Depth. Apache-2.0. ONNX conversion of depth-anything/DA3MONO-LARGE.
        Repo = 'Jens-Duttke/Depth-Anything-3-MONO-ONNX'; Rev = '17ee0593a09b26b69e0922f1e794fa32b025349e'
        File = 'da-v3-mono-large_fp16_opset21_optimized.onnx'; Sha = '33f7e4e609bb13ba7874edcc274a92a6ca5cbea8d1c54abeb1dbb2e7441fb764'
    },
    @{ # Background inpainting. Apache-2.0.
        Repo = 'Carve/LaMa-ONNX'; Rev = 'c3c0c9e468934d62e79c329e35d82dd09ff8c444'
        File = 'lama_fp32.onnx'; Sha = '1faef5301d78db7dda502fe59966957ec4b79dd64e16f03ed96913c7a4eb68d6'
    },
    @{ # Lightweight background inpainting. MIT.
        Repo = 'andraniksargsyan/migan'; Rev = '406830d0fa60666da0071c342ad2fbc8f30c5c64'
        File = 'migan_pipeline_v2.onnx'; Sha = '6f1f3530a1a2324b19752018ce756088b07973cda8d7d890034ace5c8a48c40b'
    },
    @{ # Face detector. MIT.
        Repo = 'opencv/face_detection_yunet'; Rev = '3cc26e7f1014a5ee5d74a42acee58bafc9d0a310'
        File = 'face_detection_yunet_2023mar.onnx'; Sha = '8f2383e4dd3cfbb4553ea8718107fc0423210dc964f9f4280604804ed2552fa4'
    },
    @{ # 478 face landmarks with irises. Apache-2.0. ONNX conversion of MediaPipe Face Mesh V2.
        Repo = 'fernandotonon/QtMeshEditor-facemesh-onnx'; Rev = '32714088ed9830a98df6ee653ad406a3b83ef014'
        File = 'face_landmarks.onnx'; Sha = 'd16e5a55e6a480284d468ee32469692464049518c311662ab3956681de31e3e9'
    }
)

foreach ($m in $models | Where-Object { $_.File -like $Only }) {
    $dst = Join-Path $dir $m.File
    if ((Test-Path $dst) -and ((Get-FileHash $dst -Algorithm SHA256).Hash -eq $m.Sha)) {
        "ok (cached)  $($m.File)"
        continue
    }
    $tmp = "$dst.part"
    $url = "https://huggingface.co/$($m.Repo)/resolve/$($m.Rev)/$($m.File)"
    Invoke-WebRequest -Uri $url -OutFile $tmp
    $hash = (Get-FileHash $tmp -Algorithm SHA256).Hash
    if ($hash -ne $m.Sha) {
        Remove-Item $tmp -Force
        throw "Checksum mismatch for $($m.File): got $hash"
    }
    Move-Item $tmp $dst -Force
    "ok (fetched) $($m.File)  $([math]::Round((Get-Item $dst).Length/1MB,1)) MB"
}
