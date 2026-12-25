# How DepthPaper works

## Why not a set of ready-made views

The first idea was to generate many pictures from different points in advance and show the one that fits. Instead, a 3D scene is made from the photo once, and the graphics card draws the view that is needed.

| | A set of views | A 3D scene (chosen) |
|---|---|---|
| Smoothness | jumps between neighbouring pictures | any position of the eyes, no steps |
| Coming closer to the screen | one more dimension, many times more pictures | taken into account exactly |
| Space for 4K | hundreds or thousands of pictures | 4 textures, about 130 MB |
| Consistency | the network paints every view a little differently, details flicker | everything comes from one scene |
| Sharpness | depends on the generator | the pixels of the original photo |

## The parts

**1. Preparing a photo** (`scene.rs`, once per photo, about a minute on an i9-13900KF with an RTX 4090)

1. Margins beyond the edge of the screen are painted (LaMa), so that there is something to show when the head moves.
2. DA3MONO-LARGE estimates the depth: the whole picture, 4 large pieces and 16 small ones, almost at full resolution. The small ones show thin things. Without a graphics card only the whole picture and the 4 large pieces are done, because each run takes much longer.
3. The range of depth is redistributed in favour of what is in the picture.
4. The edges of things are refined to the pixel by colour.
5. Thin things that almost blend into what is behind them (a flagpole in front of a house) are pressed onto it: they can't be cut out cleanly and would tear (`flatten_thin`).
6. Bright lamps and strings of lights throw a halo on the background. It is tied to the lamp; otherwise a bright double stays next to it in motion (`carry_glow`).
7. The background continues under the things in front: the depth is drawn in from the edge, the colour is painted by LaMa.

**2. Following the eyes** (`camera.rs`, `face.rs`, `motion.rs`)

1. YuNet finds the face, then Face Mesh follows 478 points, irises included.
2. The position of the eyes is taken from the whole head, not from the irises. The program learns the shape of the viewer's head from 25 points that facial expression doesn't move (forehead, temples, cheekbones, nose), and where the eyes sit in it. In every picture that shape is laid over the face, and shows where the eyes are. Blinking or glancing aside doesn't move the picture. While the lids are closed, differences up to 2 mm (7 mm in distance) count as errors of measurement.
3. The distance comes from the size of the rigid part of the face. The iris (11.7 mm on average) is only used to learn the real size of this face once: by itself it is too small and noisy.
4. Cameras report times in steps of 15.6 ms although they take pictures evenly. A straight line through the last 60 of them recovers the true times (`Clock`).
5. A Kalman filter estimates position and speed and predicts the point for the moment the frame is shown. The picture follows it like on a spring without oscillation: its speed never changes with a jerk. The spring is soft (1 Hz) while the head is still and stiffer (4 Hz) in motion. Below 30 mm/s the head counts as still. The values were found with `depthpaper-engine tune` from three recordings of live movement (`DEPTHPAPER_TRACE=file.csv` together with `--seconds`).
6. The usual position of the head becomes the centre. From there the photo looks like the original.

**3. Drawing** (`render.rs`, `shader.wgsl`)

The screen counts as a window: a ray goes from the eye through every pixel, and the shader finds where it meets the relief. If the ray went behind something, the back layer is used. No frames are drawn while the head is still. `docs/demo/demo.js` is the same shader in WebGL 2, for the website.

Windows moves programs without an active window to its efficient cores, where a face takes 22 ms instead of 10. So the program asks for the ordinary cores at the start (`economical` in `desktop.rs`), and late camera pictures are skipped.

**4. The desktop** (`desktop.rs`)

The window sits between the ordinary wallpaper and the icons. The user's wallpaper isn't changed: it is there again after the program ends. If a window covers the whole desktop of a monitor, drawing stops there; when all are covered, the camera is turned off too.

The same happens when nobody can see the desktop (`unseen`): the PC is locked, the screens are off, or another user is at it. Windows reports dark screens (`GUID_SESSION_DISPLAY_STATUS`). The lock is asked for twice a second instead of waiting for a message, because the program may start on a PC that is already locked. Every such change is written to the log.

Every monitor has its own window, thread, GPU device and photo, so monitors with different refresh rates don't wait for each other. The position of the eyes is converted for each monitor by its place in the Windows settings (`Seat` in `app.rs`). When the set of monitors changes, the program starts again.

A desktop with a plain colour stays as it is; the program waits there for a picture.

**5. Two programs** (`src/bin/launcher.rs`, `again.rs`)

`DepthPaper.exe` has no console window. It starts `depthpaper-engine.exe`, waits for it, and starts it again when it asks for that or has failed. The exit code says which: 75 "a new copy is needed", 77 "closed by Windows", 0 and 1 "closed by the user", anything else is a failure, with a growing pause before the next try (5, 10, 20 … seconds, up to 8 failures in a row). A photo that can't be prepared doesn't end the program: the ordinary wallpaper stays until the next photo.

When all monitors are switched off, Windows shows one screen of 1024×768 instead. The program takes this as "no monitors": it doesn't draw, turns the camera off and waits. When the set of monitors hasn't changed for two seconds, it starts again for it (`Watch` in `app.rs`).

**6. Starting with Windows** (`autostart.rs`)

The package from the Microsoft Store has a startup task, off until the user turns it on. A build of your own writes the Run entry of the current user. Both are listed in the Task Manager under "Startup apps"; when the user turns it off there, the program doesn't turn it on again.

**7. Updates**

The Store replaces the package. For that, Windows closes the program with a Restart Manager message; the program puts everything away and ends, and because it registered with `RegisterApplicationRestart`, Windows opens it again afterwards. Settings and prepared scenes stay.

**8. Where the files are** (`place.rs`)

| | Installed from the Store | Your own build |
|---|---|---|
| `settings.json` | `LocalState` of the package | the project folder |
| Scenes and `run.log` | `LocalCache\cache` of the package | `cache` in the project folder |

`settings.json` may contain:

- `follow`: `camera` or `mouse`;
- `camera`: part of the name of the camera, empty = the first real one;
- `camera_fov`: horizontal field of view of the camera in degrees, 78 by default;
- `camera_delay`: delay of the camera in seconds, only for cameras that don't report when a picture was taken;
- `depth`: strength of the relief, 1 by default;
- `camera_monitor`: the monitor with the camera, 1 = the main one, then from left to right; on a Mac also 0 = its own display, the default there;
- `side_turn`: by how many degrees the monitors at the side are turned towards the viewer, 0 by default.

## Commands

| Command | What it does |
|---|---|
| `depthpaper-engine run` | the wallpaper on all monitors |
| `… run --monitor 2` | only on the second monitor |
| `… run --mouse` | follows the mouse, no camera |
| `… run --demo` | the point of view moves by itself |
| `… run --photo file.jpg` | another photo |
| `… stop` | ends the wallpaper |
| `… autostart on` | starts it with Windows; `off` stops that, without a word it tells how it is |
| `… track` | checks the camera: position of the eyes, noise, frame rate, shift when blinking |
| `… latency --out file.csv` | the desktop gets brighter and darker and the camera records it: this measures the delay |
| `… snapshot`, `… bench` | pictures for given positions of the eyes, and the speed of drawing |

For tests: `DEPTHPAPER_NO_GPU=1` prepares photos on the processor, `DEPTHPAPER_CPU_THREADS=8` limits its threads, `DEPTHPAPER_LANGUAGE=ru` or `en` sets the language.

## Measured in December 2026

i9-13900KF, RTX 4090, two 4K monitors at 60 Hz, unless something else is said.

| What | Result |
|---|---|
| A 4K frame | 0.6–3.4 ms |
| Time between frames | median 16.7 ms, 99 % below 17.2 ms, longest 56 ms |
| Still picture, following the mouse, two monitors | 2 % of one core, 420 MB of memory |
| Reading the face at 30 pictures/s, 1080p portrait | 46 % of one core; 9 % when nobody is in front of the camera |
| Accuracy, a real face in artificial pictures | shift 0.15 pixels, noise 0.1–0.2 mm, distance 0.9 mm |
| Live camera, 1440p, 30 pictures/s | noise 0.15–0.2 mm, distance 0.8–0.9 mm; about 10 ms per picture |
| From light to the finished position of the eyes | 64 ms (95 % below 65), about 50 of it in the camera |
| From drawing a frame to light on the screen | 24 ms (seen by the camera) |
| Head still, from three recordings | steps of the picture up to 0.1 mm |
| Fast movement up to 37 cm to the side, from three recordings | error 6–14 mm (median), 20–33 mm (95 %) |
| Unevenness of that movement | 1.0–1.6 mm; the head itself 0.8–1.6 mm |
| Graphics card, picture moving on two monitors | about 33 % of an RTX 4090 at a reduced 1320 MHz, 1.1 GB of its memory |
| Blinking, live camera, head almost still | the point between the irises moved by 4.5–6.7 mm, the position from the head by 1.5–2.2 mm |
| Preparing a 4K photo | about 70 s |
| Preparing a 1920×1080 photo on 4 cores / 8 threads without a graphics card | 281 s, up to 9 GB of memory |

Not measured: a camera at 60 pictures/s, weak and built-in graphics, laptops, HDR, any Mac.

## Limits

- Both eyes see the same picture, so the depth comes from moving the head. Real stereo needs a special monitor.
- The effect is made for one viewer: the nearest face is followed.
- The relief is shallow on purpose. A really infinite depth would shift the background by half a screen, and most of the picture would have to be invented.
- Very thin things (wires, antennas) may double at the edge.
- How a window gets behind the desktop icons isn't documented by Microsoft and changed in Windows 11 24H2. It has to be checked with every new version of Windows.

## Licenses of the networks

| Network | License | |
|---|---|---|
| DA3MONO-LARGE (depth) | Apache 2.0 | used |
| LaMa (painting) | Apache 2.0 | used |
| MI-GAN (painting) | MIT | `--painter migan`: fast, but clearly worse; not in the package |
| YuNet (finding the face) | MIT | used |
| MediaPipe Face Mesh V2 | Apache 2.0 | used |
| Apple SHARP | non-commercial research only | can't be used |
| MoGe-2 (weights) | CC BY-NC-SA 4.0 | can't be used |
| Depth Anything 3 Large (not Mono) | CC BY-NC 4.0 | can't be used |

`packaging/collect-licenses.py` writes the licenses of the libraries to `licenses`.

## On a Mac

Preparing a photo, following the eyes and drawing are the same code. `src/mac/` takes the place of the Windows files for the desktop, the camera, the login item and the folders. One program does the work of both Windows programs. How it differs, how the installer and the updates are made, and what a release needs: [packaging/mac/README.md](packaging/mac/README.md).

Changes to `src/app.rs`, `nn.rs` or `scene.rs` can be checked for the Mac on Windows too, without running them: `rustup target add aarch64-apple-darwin`, then `cargo check --target aarch64-apple-darwin --bin depthpaper-engine`.

## The package for the Microsoft Store

1. Set the new version in `Cargo.toml`, and run `cargo test --release`.
2. `packaging\build-store.ps1` makes `dist\DepthPaper_<version>_x64.msix`, about 800 MB. It is unsigned: the Store signs it. With `-LayoutOnly` it makes only the folder, to try it: turn on developer mode in Windows and run `Add-AppxPackage -Register dist\layout\AppxManifest.xml`.
3. Upload it in Partner Center. The texts, pictures and answers for the listing are in `packaging/store`.

`packaging/make-icons.py` draws every icon from `assets/DepthPaper.svg`. The picture on the website and in the Store is our own, made by `assets/artwork/paper-valley.py` in Blender; `packaging/export-demo.py` turns its scene into the live demo of the website.

## Ideas

- Prepare LaMa's Fourier blocks for DirectML, so that painting runs on the graphics card too.
- Learn the camera's field of view and tilt at the first start.
- Check built-in graphics, monitors with different refresh rates and HDR.
