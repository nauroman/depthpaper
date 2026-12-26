#!/bin/bash
# Downloads what the Mac app contains besides its own code into .build/: Sparkle, which updates it,
# and ONNX Runtime, which runs the neural networks. Both are pinned: a new version is a deliberate
# change, checked like any other. For a build run from the project, ONNX Runtime also goes to
# runtime/, where such a build looks for it.
set -euo pipefail
repo=$(cd "$(dirname "$0")/../.." && pwd)
mkdir -p "$repo/.build" "$repo/runtime"
cd "$repo/.build"

# The checksum is the one GitHub lists for the release asset.
sparkle=2.10.1
if [[ ! -d sparkle/Sparkle.framework ]]; then
  curl -fsSL --retry 3 -o sparkle.tar.xz \
    "https://github.com/sparkle-project/Sparkle/releases/download/$sparkle/Sparkle-$sparkle.tar.xz"
  echo "1a856d2a9edb8e628de88121d7be04cf0e2167f8641650b78fca00b14244cf27  sparkle.tar.xz" | shasum -a 256 -c -
  rm -rf sparkle unpacked && mkdir unpacked
  tar -xJf sparkle.tar.xz -C unpacked
  mv unpacked sparkle
  rm sparkle.tar.xz
fi

# Microsoft's package for Node.js is the one that holds ONNX Runtime with WebGPU for the Mac.
# Its own download on GitHub knows only the processor and Core ML, and Core ML cannot run the
# depth network. The checksum is the one npm lists ("integrity").
ort=1.24.3
if [[ ! -f libonnxruntime.dylib ]]; then
  curl -fsSL --retry 3 -o ort.tgz "https://registry.npmjs.org/onnxruntime-node/-/onnxruntime-node-$ort.tgz"
  sum=$(openssl dgst -sha512 -binary ort.tgz | openssl base64 -A)
  if [[ $sum != "JH7+czbc8ALA819vlTgcV+Q214/+VjGeBHDjX81+ZCD0PCVCIFGFNtT0V4sXG/1JXypKPgScQcB3ij/hk3YnTg==" ]]; then
    echo "onnxruntime-node $ort is not the expected file" >&2
    exit 1
  fi
  file=package/bin/napi-v6/darwin/arm64/libonnxruntime.$ort.dylib
  tar -xzf ort.tgz "$file"
  mv "$file" libonnxruntime.dylib
  rm -rf ort.tgz package
fi
cp libonnxruntime.dylib "$repo/runtime/"
