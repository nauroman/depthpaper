What is inside DepthPaper besides its own code
==============================================

Neural networks (downloaded at the first start; they run on your Mac, and nothing is sent anywhere)

  Depth of the photo: Depth Anything 3, DA3MONO-LARGE. Copyright ByteDance Ltd.
    Apache License 2.0 (Apache-2.0.txt). https://huggingface.co/depth-anything/DA3MONO-LARGE
    Converted to ONNX and to 16-bit numbers by Jens Duttke:
    https://huggingface.co/Jens-Duttke/Depth-Anything-3-MONO-ONNX
  Hidden parts of the photo: LaMa. Copyright Samsung Research.
    Apache License 2.0 (Apache-2.0.txt). https://github.com/advimman/lama
    Converted to ONNX by Carve: https://huggingface.co/Carve/LaMa-ONNX
  Finding the face: YuNet. Copyright Shiqi Yu. MIT License (YuNet.txt).
    https://huggingface.co/opencv/face_detection_yunet
  Position of the head: MediaPipe Face Mesh V2. Copyright The MediaPipe Authors.
    Apache License 2.0 (Apache-2.0.txt). https://github.com/google-ai-edge/mediapipe
    Converted to ONNX: https://huggingface.co/fernandotonon/QtMeshEditor-facemesh-onnx

Libraries

  ONNX Runtime. Copyright Microsoft Corporation. MIT License
    (ONNX-Runtime.txt, ONNX-Runtime-third-party.txt)
  Sparkle, which installs updates. Copyright Andy Matuschak and others. MIT License (Sparkle.txt)
  Rust libraries (Rust-crates.txt)
