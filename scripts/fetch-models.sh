#!/bin/bash
# Downloads the neural networks into ./models on a Mac, about 900 MB; the same files as
# fetch-models.ps1 and src/mac/fetch.rs. With "small" only the two for the head, 5 MB. The
# program downloads them by itself too; this is for tests.
set -euo pipefail
cd "$(dirname "$0")/.."
mkdir -p models
while read -r file sha at; do
  if [[ ${1:-} == small && $file != face_* ]]; then continue; fi
  if echo "$sha  models/$file" | shasum -a 256 -c - >/dev/null 2>&1; then echo "ok $file"; continue; fi
  curl -fL --retry 3 -o "models/$file.part" "https://huggingface.co/$at/$file"
  echo "$sha  models/$file.part" | shasum -a 256 -c -
  mv "models/$file.part" "models/$file"
done <<'FILES'
face_detection_yunet_2023mar.onnx 8f2383e4dd3cfbb4553ea8718107fc0423210dc964f9f4280604804ed2552fa4 opencv/face_detection_yunet/resolve/3cc26e7f1014a5ee5d74a42acee58bafc9d0a310
face_landmarks.onnx d16e5a55e6a480284d468ee32469692464049518c311662ab3956681de31e3e9 fernandotonon/QtMeshEditor-facemesh-onnx/resolve/32714088ed9830a98df6ee653ad406a3b83ef014
lama_fp32.onnx 1faef5301d78db7dda502fe59966957ec4b79dd64e16f03ed96913c7a4eb68d6 Carve/LaMa-ONNX/resolve/c3c0c9e468934d62e79c329e35d82dd09ff8c444
da-v3-mono-large_fp16_opset21_optimized.onnx 33f7e4e609bb13ba7874edcc274a92a6ca5cbea8d1c54abeb1dbb2e7441fb764 Jens-Duttke/Depth-Anything-3-MONO-ONNX/resolve/17ee0593a09b26b69e0922f1e794fa32b025349e
FILES
