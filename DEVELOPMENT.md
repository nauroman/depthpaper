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
5. The camera sees the direction of the head very exactly, its distance only roughly: the size of the face also changes when the head turns. Position is direction times distance, so the distance is smoothed strongly (1 Hz) before it is used (`Centre` in `app.rs`). The view itself counts the head as always equally far away; otherwise the picture would stretch and shrink all the time.
6. A Kalman filter evens out the measured positions, and the picture follows them later but softly, like on a spring without oscillation (`Head`). Nothing is predicted: a prediction is wrong at every start, stop and turn, and correcting it shook the picture three times as much as the head moved. The spring is the same at every speed, because a threshold makes the picture wait and then rush after the head. The setting "Smoothness" makes it softer: 1.2 Hz at 50 %, 0.5 Hz at 100 %. At 0 % there is no smoothing except 15 Hz (0.02 s), which bridges the time between two pictures of the camera; without that every measurement would be a small jerk. `depthpaper-engine tune file.csv` shows on a recording (`DEPTHPAPER_TRACE=file.csv` together with `--seconds`) how late and how evenly the picture follows. When the face is lost, the picture holds for 3 s and then glides back.
7. The usual position of the head becomes the centre. From there the photo is seen straight on.

**3. Drawing** (`render.rs`, `shader.wgsl`)

The screen counts as a window: a ray goes from the eye through every pixel, and the shader finds where it meets the relief. If the ray went behind something, the back layer is used. No frames are drawn while the head is still.

The scene stands in one of two places (`Look` in `render.rs`):

| | Following the head (`Look::window`) | Following the mouse (`Look::relief`) |
|---|---|---|
| Place of the scene | behind the screen: from 3 to 15 cm | on the screen: from 3 cm in front of it to 9 cm behind it |
| When the point of view moves to the left | on the screen the farthest things go to the left by 20 % of that distance, the nearest by 5 % | the picture stays in its place and turns |
| Size of the photo | the size of the screen; larger when the user chooses a shift above 24 % | the size of the screen |

The user sets both in the settings window: "How far the picture moves" is the 20 %, "Depth" the difference between near and far. The usual values were found by trying, not by calculation. A scene at infinity (100 %) is what a real landscape behind a real window does, but without stereo vision it looks like a flat poster sliding behind the icons.

Both use the same prepared scene. `Look::inside` keeps the eye where the window shows only what the scene contains: with the usual values, on a 60 × 34 cm screen, 12 cm to the side and 9 cm up or down are followed exactly, and the picture stops softly before 20 and 15 cm. While the camera opens, the picture waits; if there is no camera, it changes to the relief within 1.2 s.

Monitors with the same photo can be windows into one scene (`Pane` in `app.rs`): the photo then goes on from one to the next. It is off by default, because it shows only a strip of the photo, larger and softer, and its middle falls on the gap between two monitors. It works only with the camera.

What limits the illusion is the delay: about 90 ms from a movement to its light on the screen, 50 of them in the camera. The smoothness adds to it, about 0.24 s with the usual value: an even movement that comes later looks better than an uneven one that comes in time. With the mouse the same setting makes the spring softer or firmer; the usual value is the one from version 1.0, and at 0 % the picture is where the pointer is.

When a pause begins, the picture runs out within 0.8 s instead of stopping dead. Afterwards it waits where it stands until the camera has found the head. If the pause is there because other programs keep the computer busy and lasts longer than 5 s, the card on the desktop says so (`cards` in `app.rs`). To see it, start with `DEPTHPAPER_BUSY=0`.

Windows moves programs without an active window to its efficient cores, where a face takes 22 ms instead of 10. So the program asks for the ordinary cores at the start (`economical` in `desktop.rs`), and late camera pictures are skipped.

**4. The desktop** (`desktop.rs`)

The window sits between the ordinary wallpaper and the icons. The user's wallpaper isn't changed: it is there again after the program ends. If a window covers the whole desktop of a monitor, drawing stops there; when all are covered, the camera is turned off too.

The same happens when nobody can see the desktop (`unseen`): the PC is locked, the screens are off, or another user is at it. Windows reports dark screens (`GUID_SESSION_DISPLAY_STATUS`). The lock is asked for twice a second instead of waiting for a message, because the program may start on a PC that is already locked. Every such change is written to the log.

Every monitor has its own window, thread, GPU device and photo, so monitors with different refresh rates don't wait for each other. The position of the eyes is converted for each monitor by its place in the Windows settings (`Seat` in `app.rs`). When the set of monitors changes, the program starts again.

The program also steps back when others need the computer (`load.rs`). Once a second it asks the system (`meter.rs`) how much of the processor and of the graphics card other programs use. After 5 s at 85 % or more the picture stands still and the camera goes off; after 5 s below 70 % it goes on, gliding from where it stood. Its own work doesn't count, so it doesn't stop itself while preparing a photo, and neither does `dwm.exe`, which puts our picture on the screen. Playing or recording video isn't counted either. The question takes 5 ms.

While a photo is being prepared, a card on the desktop (`card.rs`) shows the percentage and the time that is left, on every monitor that waits. It lies just above our picture, below the icons on Windows and above them on a Mac; on a Mac the percentage also stands next to the icon in the menu bar. `progress.rs` counts the finished pieces of the slow steps and measures how long one takes on this computer. To look at the card: `cargo test cards_on_the_desktop -- --ignored`. The preparation runs in a second process of the same program (`apart.rs`), because ONNX Runtime keeps gigabytes of memory after its work; that process ends by itself when the program ends or another picture is chosen.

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

The settings window (`options.rs`, opened from the menu of the icon) changes the shift, the depth and the smoothness in steps of 10 %, `one_scene` and `step_back`. It is dark or light like the apps of Windows. `settings.json` may contain:

- `follow`: `camera` or `mouse`;
- `camera`: part of the name of the camera, empty = the first real one;
- `camera_fov`: horizontal field of view of the camera in degrees, 78 by default;
- `camera_delay`: delay of the camera in seconds, only for cameras that don't report when a picture was taken;
- `depth`: strength of the relief, 1 by default;
- `shift`: how far the farthest things go along with the head, 0.2 by default, 1 = all the way;
- `smooth`: how softly the picture moves, 0.5 by default, from 0 (not at all) to 1 (floats after the viewer);
- `one_scene`: monitors with the same photo show one scene together, `false` by default;
- `step_back`: pause while other programs keep the PC busy, `true` by default; the menu of the icon has the same switch;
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
| `… snapshot`, `… bench` | pictures for given positions of the eyes, and the speed of drawing; `--window` as with the camera, otherwise as with the mouse |

For tests: `DEPTHPAPER_NO_GPU=1` prepares photos on the processor, `DEPTHPAPER_CPU_THREADS=8` limits its threads, `DEPTHPAPER_CLOSE_UPS=0` (or 1, usually 2) leaves out the fine depth, `DEPTHPAPER_LANGUAGE=ru` or `en` sets the language, `DEPTHPAPER_THEME=dark` or `light` the colours of the settings window, `DEPTHPAPER_BUSY=60` makes the pause begin at 60 % load.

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
| Head still, artificial noise like that of the camera | steps of the point of view up to 0.03 mm, 0.35 mm at smoothness 0 % |
| Delay of the picture against the head, four recordings | 100 ms at smoothness 0 %, 183 ms at 25 %, 330 ms at 50 %, about 600 ms at 100 % |
| Trembling of the picture's speed in them | 2–7 mm/s with the usual smoothness, 17–39 mm/s at 0 %; the head itself 15–37 mm/s |
| Graphics card, picture moving on two monitors | about 33 % of an RTX 4090 at a reduced 1320 MHz, 1.1 GB of its memory |
| Blinking, live camera, head almost still | the point between the irises moved by 4.5–6.7 mm, the position from the head by 1.5–2.2 mm |
| Preparing a 4K photo | about 70 s |
| Preparing a 1920×1080 photo on 4 cores / 8 threads without a graphics card | 281 s, up to 9 GB of memory |

Not measured: a camera at 60 pictures/s, weak and built-in graphics, laptops, HDR, any Mac.

## Limits

- Both eyes see the same picture, so the depth comes from moving the head. Real stereo needs a special monitor.
- The effect is made for one viewer: the nearest face is followed.
- The picture ends somewhere beyond the frame. Whoever leans far to the side sees it stop, and the last part is painted, not photographed.
- Leaning towards the screen does not show more, as a real window would: the distance is measured too coarsely for that.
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
