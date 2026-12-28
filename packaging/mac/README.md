# DepthPaper for Mac: package, updates, release

People download `DepthPaper-macOS.pkg` from the newest GitHub release. Installed copies then update themselves with [Sparkle](https://sparkle-project.org), as ArrowKeys, Ambitype and HotkeyAI do. It needs a Mac with Apple silicon and macOS 14 or later, because ONNX Runtime has no newer version for Intel.

| File | What it does |
|---|---|
| `fetch.sh` | downloads Sparkle and ONNX Runtime, both pinned by checksum |
| `build.sh dist [app folder]` | builds `DepthPaper.app` and `dist/DepthPaper-macOS.pkg` |
| `notarize.sh` | lets Apple check a file and attaches the result |
| `update.sh` | makes the update zip and the signed `appcast.xml` for installed copies |
| `update-key.txt` | public half of the update key |
| `make-icon.py` | draws `assets/DepthPaper.icns` from `assets/DepthPaper.svg` |
| `licenses/` | made by `python packaging/collect-licenses.py mac` after every change of the crates |

Without `MAC_APP_IDENTITY` the app is signed ad hoc and never updates itself: that is for tests. macOS then asks for the camera again after every build.

## Before the first release

1. Make the update key on a Mac and keep the private half in the keychain. Whoever has it can send updates to every installed copy, and without it nobody can.

   ```bash
   bash packaging/mac/fetch.sh
   .build/sparkle/bin/generate_keys --account depthpaper        # prints the public key
   .build/sparkle/bin/generate_keys --account depthpaper -x key # private half, for the secret below
   ```

   Put the public key into `update-key.txt` and commit it. Delete the file `key` once the secret is saved.
2. Create the environment `mac-release` in the repository settings, limited to `main` and tags `v*`, with these secrets. All but the last are the same as in the ArrowKeys repository.

   | Secret | Content |
   |---|---|
   | `MAC_APP_P12`, `MAC_INSTALLER_P12` | Developer ID Application and Installer certificates, base64 |
   | `MAC_P12_PASSWORD` | their password |
   | `ASC_API_KEY_P8`, `ASC_KEY_ID`, `ASC_ISSUER_ID` | App Store Connect API key for the notarization, the file in base64 |
   | `SPARKLE_ED_KEY` | private half of the update key |

3. Run the workflow *Mac* by hand on `main`: it signs and notarizes everything, but publishes nothing.

## A signed package without GitHub

On the Mac that signs HotkeyAI, whose keychain holds the certificates and a notarization profile. It needs the update key in `update-key.txt` (step 1 above). Publishes nothing.

```bash
identity() { security find-identity -v -p basic | sed -n "s/.*\"\($1: .* (B7UFH23G3L)\)\"\$/\1/p" | head -1; }
MAC_APP_IDENTITY=$(identity 'Developer ID Application') MAC_INSTALLER_IDENTITY=$(identity 'Developer ID Installer') \
  bash packaging/mac/build.sh dist .build/app
NOTARY_PROFILE=<profile> bash packaging/mac/notarize.sh dist/DepthPaper-macOS.pkg
spctl --assess --type install -vv dist/DepthPaper-macOS.pkg   # source=Notarized Developer ID
```

The update for installed copies, `DepthPaper-macOS-update.zip` and `appcast.xml`, comes from the same app. macOS asks for the update key in the keychain.

```bash
NOTARY_PROFILE=<profile> SPARKLE_ACCOUNT=depthpaper bash packaging/mac/update.sh .build/app/DepthPaper.app dist
```

To see a whole update without publishing anything: `tests/mac-update.sh` puts an older copy in place of the installed app and waits until that has found, checked and installed the newer one by itself and opened it. It takes up to ten minutes, in which nobody may use the Mac. GitHub's Mac does the same with every change.

```bash
MAC_APP_IDENTITY="Developer ID Application: …" SPARKLE_ACCOUNT=depthpaper DEPTHPAPER_UPDATE_TEST=1 bash tests/mac-update.sh dist/checks
```

## A release

Raise `version` in `Cargo.toml`, commit, and push the tag `v` + version. The workflow builds, signs, installs the package on a clean Mac, draws a wallpaper there, scans the files and publishes the release. Installed copies find it within a day and install it when nobody has touched the Mac for five minutes.

The apps read `releases/latest/download/appcast.xml`. So **every** release marked as latest must hold the Mac files; mark one without them as a pre-release.

## How the Mac version differs

Everything about the picture is shared with Windows: depth, hidden background, drawing, head tracking and motion. `src/mac/` holds the files that take the place of the Windows ones with the same names, and a few more:

| File | On a Mac |
|---|---|
| `desktop.rs` | a window one level above the wallpaper and below the icons, on every Space; tells whether anybody can see it |
| `menu.rs` | menu bar icon, messages, the main thread, start again after a failure |
| `card.rs` | the card on the desktop that shows how far a photo is |
| `camera.rs` | camera through AVFoundation; the Mac's own camera first, an iPhone last, Center Stage off |
| `options.rs` | the settings window |
| `meter.rs` | how busy other programs keep the processor and the graphics chip; the latter from the `AppUsage` the driver notes for each program |
| `photo.rs` | reads the wallpaper with ImageIO, HEIC included |
| `fetch.rs` | downloads the neural networks at the first start, continues after an interruption, checks SHA-256 |
| `updater.rs` | Sparkle |
| `autostart.rs`, `welcome.rs`, `place.rs` | login item, first question, folders |

- macOS wants windows and menus on the main thread, so the program itself runs on another one.
- The depth network runs on the graphics chip through ONNX Runtime with WebGPU. Core ML cannot run it. Without WebGPU it falls back to the processor, which takes many minutes for a photo.
- Networks and settings are in `~/Library/Application Support/DepthPaper`, prepared photos and `run.log` in `~/Library/Caches/DepthPaper`. They stay after the app is moved to the Trash.
- Command line: `/Applications/DepthPaper.app/Contents/MacOS/DepthPaper run --demo`, `stop`, `track` and so on, as on Windows. Started from Terminal, macOS asks for the camera in the name of Terminal.
- From the project: `bash packaging/mac/fetch.sh`, then `cargo run --release -- run`.
