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

## A release

Raise `version` in `Cargo.toml`, commit, and push the tag `v` + version. The workflow builds, signs, installs the package on a clean Mac, draws a wallpaper there, scans the files and publishes the release. Installed copies find it within a day and install it when nobody has touched the Mac for five minutes.

The apps read `releases/latest/download/appcast.xml`. So **every** release marked as latest must hold the Mac files; mark one without them as a pre-release.
