# Madden Deluxe Texture Downloader

This is a tool to download the Madden Deluxe texture packs, built with Tauri (Rust + React).

One codebase builds every loader. Each game is a folder under [`games/`](games/) holding
the only strings that differ; `GAME` picks it at build time, so no file is ever edited to
switch games and all of them can be built at once.

| Loader | Texture repo | PS2 folder |
| ------------- | ------------- | ------------- |
| Madden 04 Deluxe | [madden04deluxe](https://github.com/maddendeluxe/madden04deluxe) | `SLUS-20752` |
| Madden 05 Deluxe | [madden05deluxe](https://github.com/maddendeluxe/madden05deluxe) | `SLUS-21000` |
| Madden 09 Deluxe | [madden09deluxe](https://github.com/maddendeluxe/madden09deluxe) | `SLUS-21770` |
| Madden 12 Deluxe | [madden12deluxe](https://github.com/maddendeluxe/madden12deluxe) | `SLUS-21946` |


# Download Links

| Game | Windows | MacOS | Linux |
| ------------- | ------------- | ------------- | ------------- |
| Madden 04 Deluxe | [Windows](https://github.com/maddendeluxe/maddendeluxe-textures-downloader-v2/releases/download/v2.0.1/Madden.04.Deluxe.Texture.Downloader.Tool.v2.0.1.WINDOWS.zip) | [MacOS](https://github.com/maddendeluxe/maddendeluxe-textures-downloader-v2/releases/download/v2.0.1/Madden.04.Deluxe.Texture.Downloader.Tool.v2.0.1.MACOS.zip) | [Linux](https://github.com/maddendeluxe/maddendeluxe-textures-downloader-v2/releases/download/v2.0.6/linux-madden04.texturedownloader.zip) |
| Madden 05 Deluxe | Windows | MacOS | Linux |
| Madden 09 Deluxe |[Windows](https://github.com/maddendeluxe/maddendeluxe-textures-downloader-v2/releases/download/v2.0.1/Madden.09.Deluxe.Texture.Downloader.Tool.v2.0.1.WINDOWS.zip)| [MacOS](https://github.com/maddendeluxe/maddendeluxe-textures-downloader-v2/releases/download/v2.0.1/Madden.09.Deluxe.Texture.Downloader.Tool.v2.0.1.MACOS.zip) | [Linux](https://github.com/maddendeluxe/maddendeluxe-textures-downloader-v2/releases/download/v2.0.6/linux-madden09.texturedownloader.zip) |
| Madden 12 Deluxe | [Windows](https://github.com/maddendeluxe/maddendeluxe-textures-downloader-v2/releases/download/v2.0.1/Madden.12.Deluxe.Texture.Downloader.Tool.v2.0.1.WINDOWS.zip) | [MacOS](https://github.com/maddendeluxe/maddendeluxe-textures-downloader-v2/releases/download/v2.0.1/Madden.12.Deluxe.Texture.Downloader.Tool.v2.0.1.MACOS.zip) | [Linux](https://github.com/maddendeluxe/maddendeluxe-textures-downloader-v2/releases/download/v2.0.6/linux-madden12.texturedownloader.zip) |

Releases: [maddendeluxe-textures-downloader-v2](https://github.com/maddendeluxe/maddendeluxe-textures-downloader-v2/releases/tag/release)

## Table of Contents
- [Features](#features)
  - [Mod Installer](#introduction--installer)
  - [Mod Updater](#introduction--updater)
  - [Post-Sync Verification](#introduction--verification)
- [Handling User-Custom Textures](#custom-textures)
- [Installation](#installation)
  - [Windows](#installation--windows)
  - [macOS](#installation--macos)
  - [Linux](#installation--linux)
- [Uninstalling](#uninstalling)
- [Using the App](#usage)
  - [First Time Setup](#usage--setup)
  - [Updating and Syncing](#usage--sync)
  - [Running for a Launcher, and Updating Itself](#usage--headless)
- [Uninstalling](#uninstalling)
- [Building the Linux Bundles Yourself](#linux-build)
- [License](#license)

---

## Features <a name="features">

For users of a PS2 mod that requires a massive folder of replacement textures, downloading multi-GB zip files and keeping things updated can be tedious. This app provides:

### Mod Installer <a name="introduction--installer">

The **First Time Setup** uses Git sparse checkout to efficiently download only the texture files you need (not the entire repository). This is faster and more reliable than downloading a massive zip file, which can fail or become corrupted. The installer automatically places textures in the correct location within your emulator's textures folder.

An install for **PenguinScreen2** downloads the pack's files one by one, several at a time, straight onto the drive the texture pack folder is on, and checks every file as it arrives. A texture pack folder that is a link or a junction to another drive (an SD card, a second disk) works, nothing large is written to the drive of the textures folder in that case, and an install that was interrupted continues where it stopped. A drive without room for the pack is refused before anything is downloaded. If GitHub refuses that download, the install uses Git as described above. To use Git from the start, set the environment variable `TEXTURES_DOWNLOADER_INSTALL=git` before starting the app.

<img src="assets/screenshot-install.jpg" alt="Screenshot of first time install screen." width="400">

### Mod Updater <a name="introduction--updater">

The **Sync** feature keeps your textures up-to-date with two modes:

- **Download New Content** (Incremental Sync): Quickly grabs only the changes since your last sync. Uses the GitHub Compare API to identify new, modified, renamed, and deleted files.

- **Full Sync**: Compares every local file against the repository using SHA hash verification. Use this occasionally or when experiencing texture issues.

Both modes will:
- Download new and modified files
- Rename/move files that were reorganized
- Delete files that were removed from the project
- Preserve your disabled textures (dash-prefixed files)
- Never touch your `user-customs` folder inside `replacements`
- Never touch files the mod did not put there, such as the emulator's own `dumps` folder or a texture folder you added yourself

<img src="assets/screenshot-sync.jpg" alt="Screenshot of post-install sync screen." width="400">

### Post-Sync Verification <a name="introduction--verification">

After every sync, the app performs a quick file count verification to ensure your local installation matches the repository. If a mismatch is detected, you'll be prompted to run a Full Sync to resolve discrepancies.

<img src="assets/screenshot-verification.png" alt="Screenshot of post-sync verification." width="400">

---

## Handling User-Custom Textures <a name="custom-textures">

This app is designed with texture customization in mind:

### The `user-customs` Folder

Put all of your custom textures in the `user-customs` folder (inside the `replacements` folder). **The app will never modify, update, or delete anything in this folder.** This is the safe place for your personal textures and DLC content.

With the PenguinScreen2 target, Sync also keeps the team's mods in the `MODS` folder up to date (their files sit in folders named `user-customs` too). Keep your own files out of the mod folders there: Sync may replace or remove them.

### Disabling Default Textures

When using custom textures, you need to disable the mod's default texture so yours takes precedence. To do this:

1. **Keep the default texture in place** (don't delete it)
2. **Prepend the filename with a dash** (e.g., rename `3a30272f374c5d47.png` to `-3a30272f374c5d47.png`)

The dash prefix "disables" the texture - the emulator ignores it, but the app still recognizes it. When the mod team updates that texture, **your disabled version will be updated too**, keeping you in sync without breaking your custom texture.

**Important**: If you delete the default texture instead of disabling it, the sync will re-download it and potentially cause conflicts with your custom texture.

---

## Installation <a name="installation"></a>

### Windows <a name="installation--windows"></a>

1. Download `windows-portable.zip` from the [latest release](../../releases/latest)
2. Extract the zip file somewhere on your computer (e.g., `C:\Apps\` or your Desktop)
3. Open the extracted folder and run the `.exe` file to launch the app

**Note**: The app includes a bundled copy of Git (MinGit), so you don't need to install Git separately.

#### Updating the App (Windows)

1. Download the new `windows-portable.zip` from the latest release
2. Extract and replace the existing app folder
3. Your settings (including GitHub API token) are stored separately and will be preserved

### macOS <a name="installation--macos"></a>

1. Download the Mac installer file from the [latest release](../../releases/latest)
2. Open the DMG and drag the app to your Applications folder
3. On first launch, right-click the app and select "Open" to bypass Gatekeeper. In some cases you might need to go to Setting > Privacy & Security, scroll down, and allow the app to run in the Security settings section.

#### Updating the App (macOS)

Simply download the new `.dmg` and drag the app to your Applications folder, replacing the old version. Your settings are stored in your user Library folder and will be preserved.

### Linux <a name="installation--linux"></a>

The app uses your system's Git, so install it first if you haven't (`sudo apt install git`, `sudo dnf install git`, or `sudo pacman -S git`).

**AppImage** (any distro):

1. Download the `.AppImage` from the [latest release](../../releases/latest)
2. Make it executable and run it:
   ```bash
   chmod +x Madden*.AppImage
   ./Madden*.AppImage
   ```
   You can also right-click the file, open Properties, tick "Allow executing as program" and double-click it.

AppImages need `libfuse2`, which Ubuntu 22.04 and newer and Debian 12 no longer install by default. If you get `dlopen(): error loading libfuse.so.2`, run `sudo apt install libfuse2` (Ubuntu 24.04: `sudo apt install libfuse2t64`) or start the app with `./Madden*.AppImage --appimage-extract-and-run`. Fedora and SteamOS already have it.

**Debian / Ubuntu**: download the `.deb` and run `sudo apt install ./madden*.deb`.
**Fedora**: download the `.rpm` and run `sudo dnf install ./madden*.rpm`.

Live download progress uses the `script` command from `util-linux`, which is present on virtually every distro. Without it the install still works, just without percentages.

If the window opens blank, your WebKitGTK build is fighting the GPU driver. The app already sets `WEBKIT_DISABLE_DMABUF_RENDERER=1` for you; if it still happens try `WEBKIT_DISABLE_COMPOSITING_MODE=1 ./Madden*.AppImage`.

#### Steam Deck

Switch to Desktop Mode, download the `.AppImage` to your home folder, then follow the AppImage steps above (SteamOS ships both `git` and `libfuse2`, so nothing needs installing). When the app asks for your PCSX2 textures directory, use the one that matches how you installed PCSX2:

| PCSX2 install | Textures directory |
|---|---|
| EmuDeck (internal storage) | `/home/deck/Emulation/storage/pcsx2/textures` |
| EmuDeck (SD card) | `/run/media/mmcblk0p1/Emulation/storage/pcsx2/textures` |
| PCSX2 Flatpak from Discover | `/home/deck/.var/app/net.pcsx2.PCSX2/config/PCSX2/textures` |
| PCSX2 AppImage | `/home/deck/.config/PCSX2/textures` |

PCSX2 shows the exact folder under Settings > Graphics > Texture Replacements. Type or paste the path into the box if the Browse dialog is awkward with the trackpad.

#### Updating the App (Linux)

Download the new `.AppImage`/`.deb`/`.rpm` and replace or reinstall. Your settings live in `~/.local/share/com.madden09deluxe.textures-downloader` and will be preserved.

#### No-app alternative: the shell script

If you'd rather not run a GUI at all, `src/download_textures.sh` does the first-time install from a terminal on Linux or macOS. Copy it into your PCSX2 textures folder and run `./download_textures.sh`, or pass the folder as an argument. Updates afterwards still need the app's Sync tab.

---

## Using the App <a name="usage"></a>

### First Time Textures Installation <a name="usage--setup">

1. Select the **Install** tab
2. Browse to your PCSX2 textures folder. You can find the exact path in PCSX2 (or AetherSX2) at Settings > Graphics > Texture Replacements.
3. Click **Start Installation**
4. Wait for the download to complete (this may take a while for large texture packs)

The installer uses Git sparse checkout to efficiently download only the texture files. Progress is displayed in real-time. 

**Requirements for Mac Users Only**: Git must be installed. If you don't have it, install Xcode Command Line Tools by running in Terminal:
```bash
xcode-select --install
```

<img src="assets/screenshot-installdone.png" alt="Screenshot of installation complete screen." width="400">

#### Installing for PenguinScreen2 <a name="usage--penguinscreen2">

Choose **PenguinScreen2** under **Emulator** and pick a **Texture pack release**: a release tag of the
texture pack (for example `v0.6.1-beta`) or `main`. Browse to PenguinScreen2's textures folder. The
pack then goes in as one named folder that PenguinScreen2 can pick by name:

```
<textures>/<SLUS>/replacements/<base>--v<version>/   the pack's replacements (the textures)
<textures>/<SLUS>/<base>/                            MODS, alternates, the JSGME files and the rest
```

`<base>` is the pack's name, the one the game's PenguinScreen2 profile asks for: the texture repository's
name and the release's version number (`v0.6.1-beta` gives `madden09deluxe-0-6-1`; for `main`, the newest
release's), unless a launcher names another. `<version>` is the release itself, and
comes from the release tag (`v0.6.1-beta` gives `0.6.1-beta`); for `main`, or a tag that is
not a version number, it is the commit's date and short id (`20261002-5cbfe8f-main`). A sync updates the
files of that release and, when the version changes, renames the folder in one step, so there is only
ever one folder per pack. Other packs in `replacements/` and the emulator's `dumps/` are never touched.
While an install or a sync runs, the app holds `<textures>/<SLUS>/replacements/.<base>.lock`.

A launcher can open the app already pointed at the folder and release, so the player is not asked:

```
<app> --target penguinscreen2 --textures-dir <PenguinScreen2 textures folder> --ref <tag or main> [--pack-base <base>]
```

Without `--pack-base` the base is read from `--ref`; `--ref main` (or a tag that is not a version number)
then needs `--pack-base`, since which game version the pack is for is not in its name.

The lock file is shared: a program that changes the pack folder creates it first (create-new, so only one
program can hold it), writes `{"holder": "<its name>", "pid": <its process id>}` into it, and deletes it
when done. The app will not start an install or a sync while someone else holds it; a lock whose process
is gone is taken over. `<textures>/<SLUS>/<base>/.pack-install.json` records the installed release, its
commit, version and folder.

### Updating and Syncing <a name="usage--sync">

1. Select the **Sync** tab
2. Optionally, add a GitHub API Token (instructions below)
3. Choose your sync mode:
   - **Download New Content**: Fast, only downloads changes since last sync (recommended for regular use)
   - **Full Sync**: Compares all files, slower but thorough (use occasionally or when troubleshooting)
4. Click **Run Sync**

<img src="assets/screenshot-syncmodes.jpg" alt="Screenshot of sync mode options." width="400">

**Warning Dialogs**: When running a Full Sync, if files will be replaced or deleted, you'll see a warning dialog listing the affected files. This gives you a chance to back up any custom textures to the `user-customs` folder before proceeding.

<img src="assets/screenshot-warning.png" alt="Screenshot of file deletion warning." width="400">

#### GitHub API Token (optional)

Sync works without a token. Without one, GitHub allows 60 requests an hour from your address, and a sync uses a few
(the texture files themselves are downloaded outside that limit). If the downloader says GitHub's limit was reached,
wait for the time it names, or add a token, which lifts the limit. Here's how to get one:

1. Create a free Github account, if needed, and generate a "Fine-Grained" API token. Go to Settings > Developer Settings > Personal Access Tokens > Fine-Grained Tokens > [Generate New Token](https://github.com/settings/personal-access-tokens/new?name=Textures+Downloader&description=Token+for+syncing+textures&expires_in=365).
2. Give it a name (e.g., "PS2 Mod Textures Downloader")
3. Set expiration to 1 year (maximum)
4. **No permissions are needed** - leave everything unchecked
5. Click "Generate Token" and copy it
6. Paste the token into the app's GitHub API Token field and click Save.

<img src="assets/screenshot-apikey.jpg" alt="Screenshot of github api screen." width="400">

### Running for a Launcher, and Updating Itself <a name="usage--headless"></a>

A launcher can run the downloader with no window: `--headless install` or `--headless sync`, together with the PenguinScreen2 request (`--target penguinscreen2 --textures-dir DIR --ref RELEASE --pack-base NAME`). It prints its progress as one JSON line per message and ends with a `headless-result` line that says whether it worked; the exit code is 0 when it did.

#### Updating itself

In a headless run, the downloader first checks for a newer release of itself:

- **Where it comes from:** this repository's newest release on GitHub. Only the archive for your system and game is taken (`linux-<game>.texturedownloader.zip` or `windows-<game>.texturedownloader.zip`), and only from this repository's release downloads.
- **What is checked:** the release must be newer than the copy you have. The archive's sha256 must match the sha256 GitHub publishes for it; a release without one is not taken. The archive is unpacked only if every name in it is a plain path inside its folder, with no links. The new copy's sha256 (on Windows, its whole folder's) is recorded and checked again before every use. There is no signature check beyond GitHub's sha256.
- **If a check fails:** nothing is kept, the progress says why, and the run goes on with the copy you have.
- **If your system will not start the new copy** (for example Windows Smart App Control, which can block an unsigned program it does not know yet): the run goes on with the copy you have, and that release is not tried again. A newer release is.
- **Where the copies live:** in the downloader's own data folder, under `self-update` (Linux: `~/.local/share/<app id>/self-update`; Windows: `%LOCALAPPDATA%\<app id>\self-update`). The copy you installed is never changed or moved.
- **Which copy runs:** a headless run uses the newest checked copy. When you open the downloader with its window, it runs the copy you installed.
- **Turning it off:** untick *Keep this downloader up to date by itself* at the bottom of the window, or add `--no-self-update` to the command line. Either way no newer release is taken and no newer copy is used.
- **Going back:** delete the `self-update` folder. The copy you installed is used again.

---

## Uninstalling <a name="uninstalling"></a>

#### Uninstalling (Windows)

1. Delete the app folder you extracted
2. To remove saved settings, delete `%LOCALAPPDATA%\com.madden09deluxe.textures-downloader` (paste this path
  in File Explorer's address bar)

#### Uninstalling (MacOS)

1. Delete the app from Applications
2. Delete `~/Library/Application Support/com.madden09deluxe.textures-downloader`

#### Uninstalling (Linux)

1. Delete the `.AppImage`, or `sudo apt remove madden-09-deluxe-downloader` / `sudo dnf remove madden-09-deluxe-downloader`
   (the package is named after the loader you installed, e.g. `madden-12-deluxe-downloader`)
2. Delete `~/.local/share/com.madden09deluxe.textures-downloader`

---

## Building the Linux Bundles Yourself <a name="linux-build"></a>

CI builds the AppImage, `.deb` and `.rpm` for **every game** on every push, but you can build them on any Linux box with rootless Podman (or Docker) without installing Rust or WebKitGTK on the host:

```bash
tools/linux-build/build.sh                       # every loader in games/
tools/linux-build/build.sh --game madden12       # just one
tools/linux-build/build.sh --game all --bundles "appimage"
tools/linux-build/build.sh --self-test           # container recipe, manifests, and CI coverage
```

Each game lands in its own `build-output/<game>/` with the bundles, a rendered
`download_textures.sh` and a `SHA256SUMS`. Switching games edits nothing: `GAME`
selects the constants that `src-tauri/build.rs` and `vite.config.ts` read from
[`games/<id>/game.json`](games/), and `--config games/<id>/tauri.conf.json` gives the
bundle its name and identifier. See [`games/README.md`](games/README.md) to add a loader.

The container is an Ubuntu 22.04 image with the same packages as the CI job, so a local build matches what the release workflow produces.

**If you build the AppImage by hand** with `npx tauri build`, run the post-processing step
afterwards:

```bash
tools/linux-build/strip-bundled-wayland.sh src-tauri/target/release/bundle/appimage/*.AppImage
```

The bundler copies the build machine's `libwayland-*` into the AppImage. On a Wayland
desktop those clash with the user's own Mesa driver, EGL refuses the display and the window
opens but never paints. `build.sh` and CI do this for you; a hand-rolled `tauri build` does
not. `--check` on the same script fails if any are still bundled.

---

## License <a name="license">

PS2 Textures Downloader © 2024-2026 by JD6-37 is licensed under [CC BY-NC 4.0](http://creativecommons.org/licenses/by-nc/4.0/)

This license requires that reusers give credit to the creator. It allows reusers to distribute, remix, adapt, and build upon the material in any medium or format, for noncommercial purposes only.
