<p align="center">
  <img src="docs/icon.svg" width="112" height="112" alt="DepthPaper icon">
</p>

<h1 align="center">DepthPaper</h1>

<p align="center">
  <b>Look into your wallpaper.</b><br>
  DepthPaper gives the photo on your desktop real depth. Move your head, and you look around the
  trees, houses and people in it, as if the screen were a window. Free for Windows and Mac.
</p>

<p align="center">
  <a href="https://nauroman.github.io/depthpaper/"><b>Website, with a live demo</b></a>
  &nbsp;&nbsp;
  <a href="https://nauroman.github.io/depthpaper/privacy.html">Privacy</a>
  &nbsp;&nbsp;
  <a href="https://ko-fi.com/nauroman">Support on Ko-fi</a>
</p>

<p align="center">
  <img src="docs/images/readme-demo.webp" width="720" alt="Animation: a valley cut from paper, seen from the left and from the right. The fir trees and the red cabin in front move more than the mountains and the sun behind them.">
</p>

## What it does

- Takes the wallpaper you already have. There is nothing to set up and no pictures to buy.
- Follows your head with the webcam. Blinking or glancing aside doesn't move the picture.
- Works without a webcam too: the picture then follows the mouse. You choose at the first start.
- Gives every monitor its own photo, drawn for its own place on your desk.
- Notices a new wallpaper, a slideshow included, and prepares it in the background.
- Stops drawing and turns the camera off when windows cover the desktop, the computer is locked or the screens are off.
- Pauses while other programs keep the computer busy.
- Lives as a small keycap near the clock or in the Mac's menu bar. Click it for the settings, the camera, opening at sign-in and more, in English or Russian.

Your own wallpaper is never changed. Quit DepthPaper and it is there again.

## Install

### Mac

Download [DepthPaper-macOS.pkg](https://github.com/nauroman/depthpaper/releases/latest/download/DepthPaper-macOS.pkg)
from the [newest release](https://github.com/nauroman/depthpaper/releases/latest) and open it. You need a Mac with
Apple silicon (M1 or later) and macOS 14 or later; 16 GB of memory are recommended.

At the first start DepthPaper asks whether to use the camera, and downloads its neural networks, 900 MB. A new photo
takes some minutes to prepare; until then your usual wallpaper stays. New versions install themselves while you are away.

To remove it, choose Quit DepthPaper in its menu and move it from Applications to the Trash. The networks and prepared
photos stay in `~/Library/Application Support/DepthPaper` and `~/Library/Caches/DepthPaper`; delete these folders too.

### Windows

Get it free [from the Microsoft Store](https://apps.microsoft.com/detail/9PCT0KV8XMG7), which also keeps it up to
date. Or [build it yourself](#build-it-yourself).

You need 64-bit Windows 11, or Windows 10 version 2004 or later. A graphics card with DirectX 12 and
16 GB of memory are recommended. A new photo takes about a minute on a fast PC, and took about five
minutes in a test with four processor cores and no graphics card. After that it opens within seconds.

## Privacy

Camera pictures are looked at on your computer and forgotten at once; DepthPaper never saves or sends
them. On Windows it never connects to the internet: the neural networks come with it. On a Mac it
downloads them once and looks for a new version once a day, and that is all. No account, no analytics,
no advertising. More in the [privacy policy](https://nauroman.github.io/depthpaper/privacy.html).

## How it works

1. A neural network ([Depth Anything 3](https://github.com/ByteDance-Seed/Depth-Anything-3)) measures how far away everything in the photo is.
2. A second one ([LaMa](https://github.com/advimman/lama)) paints what is hidden behind the things in front, so there is something to see when you look past them.
3. Two small ones ([YuNet](https://github.com/opencv/opencv_zoo/tree/main/models/face_detection_yunet) and [MediaPipe Face Mesh](https://ai.google.dev/edge/mediapipe/solutions/vision/face_landmarker)) find your head and where your eyes are in it.
4. The graphics card draws the scene for exactly that point of view, in a window between your wallpaper and your icons.

The details, measurements and limits are in [DEVELOPMENT.md](DEVELOPMENT.md).

## Build it yourself

You need [Rust](https://rustup.rs), Visual Studio with C++, and the .NET SDK (it checks a signature).

```powershell
.\scripts\fetch-models.ps1     # the neural networks, about 930 MB, once
.\scripts\fetch-runtime.ps1    # ONNX Runtime and DirectML, once
cargo build --release
.\target\release\DepthPaper.exe
```

`DepthPaper.exe` stays in the background and looks after the wallpaper. For development there is
`depthpaper-engine.exe`, which does the work and has a command line; run it without arguments for help.

On a Mac you need Rust and Xcode's command line tools. The program downloads the networks by itself.

```bash
bash packaging/mac/fetch.sh             # ONNX Runtime and Sparkle, once
cargo run --release --bin depthpaper-engine -- run
bash packaging/mac/build.sh dist        # the installer
```

## More from us

[ArrowKeys](https://nauroman.github.io/arrowkeys/) ·
[Ambitype](https://nauroman.github.io/ambitype-site/) ·
[HotkeyAI](https://nauroman.github.io/HotkeyAI/) ·
[Say Metronome](https://saymetronome.com) ·
[ROTORLASH](https://rotorlash.com)

## License

[MIT](LICENSE). The neural networks and libraries have their own licenses, listed in [licenses](licenses/README.txt).
