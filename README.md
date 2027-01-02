# Yuva

**An image viewer that is nothing but the image.** (But is also video and music player...)

![Yuva showing a picture: no toolbar, no status bar, no titlebar, only the picture](docs/screenshot.png)
*Artwork in the screenshot: [yatheihei123 on ArtStation](https://yatheihei123.artstation.com/projects/1NQ6ZZ)*

Open a picture and that is all you see. No toolbar, no status bar, no thumbnail strip, not even a titlebar. The window is the picture, edge to edge.

Everything else is there the moment you reach for it, and gone when you don't:

- **The titlebar** fades in when the pointer comes to the top of the window, with an image counter ("36 / 8374") under it, and leaves with the pointer. Lock it if you want it to stay.
- **Previous / next** appear in the middle of the left and right sides when you hover there.
- **The seek bar** of a video rises from the bottom when the pointer gets near it.
- **Everything else** is a right-click away, or a key: Fit and Gallery sit on top of the menu.

Yuva is also file-first: the picture on screen is still a *file*. Drag it straight out into Explorer or another application, rename it, crop it, rotate it, send it to your favorites or the trash, and move through its folder (or the next folder) without opening anything else. Videos and music play in the same window.

For Windows and Linux. Yuva is written in Rust and uses [egui](https://github.com/emilk/egui) / [eframe](https://github.com/emilk/egui) for its interface. Made as personal replacement for honeyview. 

## Features

- **Drag files out of the viewer.** Drag a fitted image into Explorer or another application. Hold **Ctrl** to copy or **Shift** to move.
- **Folder view (G) with Details, List and Icons layouts.** Icons shows thumbnails, videos included through ffmpeg (Ctrl + mouse wheel changes the size); the layout is remembered. Folders show the custom icons and the "has loose files" marker set in [Yile](https://github.com/YamaKoira/Yile), read from the folder's own hidden `.ycore` folder or the drive's icon index (the folder's own wins), and Yile's default folder icons.
- **Fast folder navigation.** Use the arrow keys, or click the middle of the window's left / right side (an arrow appears on hover; not while zoomed in), to move between images in the same folder. **Right-click** those sides to jump to the previous/next sibling folder (no wrap-around; folders without images are skipped). Neighbouring images are decoded in the background and cached to make navigation feel immediate.
- **Room for the picture.** Yuva draws its own titlebar and hides it over pictures and videos, so the media reaches the top of the window. Move the pointer to the top of the window and the bar fades in over the picture; it goes away as soon as the pointer leaves it. **Lock** (or **L**) keeps it showing and moves the picture down below it, without resizing the window. An image counter ("36 / 8374") comes in with the bar and shows for a moment after each image change; its pin keeps it showing until Yuva closes (Settings can turn it off). With the titlebar locked, the count is in its title instead. The folder view and Music mode always show the titlebar. Settings > General > Use the system titlebar brings back the normal one.
- **Right-click menu.** Fit and Gallery sit as icons on top of the menu, with Crop (pictures) or Editor (videos) right below them.
- **Zoom and pan.** Zoom with the mouse wheel, zooming around the cursor; drag to pan when zoomed in. Fit the image to the window again at any time.
- **Animated images.** GIF, APNG and animated WebP files play in the viewer.
- **Useful file operations.** Rename files, move them to the Recycle Bin, or permanently delete them after confirmation.
- **Favorites.** Copy the current file into a configurable favorites folder without silently overwriting an existing file.
- **Rotate and save.** Rotate JPEGs by updating their EXIF orientation (nothing else in the file changes) and rotate PNG pixels directly. Rotation-to-disk is currently supported for JPEG and PNG.
- **Crop.** Press **C** (or right-click > Crop, under the icons) to draw a box on an image and save it as `name-crop.ext` next to the original (`name-crop (1).ext` and so on if that exists). Pixel-exact; JPEG is saved at quality 95. GIFs and animated PNGs are cropped through ffmpeg with every frame's timing kept (animated WebP: convert it to GIF first). Video files can also be cropped.
- **High-quality smoothing.** When a big image is zoomed out, Yuva resamples it to exactly the size on screen with a Lanczos filter a moment after you stop zooming, so fine lines stay clean instead of turning jaggy.
- **Image details.** Inspect file properties, dimensions, format, and available metadata. Left / Right still browse while Properties is open, and the details follow.
- **Settings, controls, About and Properties slide in from the right**, over the picture, instead of opening windows. A click beside the panel, its X or Esc slides it out again.
- **Adjustable background.** Choose a solid background colour or a checkerboard for transparency.
- **Open in external editor.** Configure an image editor and a video editor and launch the current file in them (right-click > File operation).
- **Persistent settings.** Yuva remembers its settings between runs, and its window's size and place (Settings > Window sets the smallest size it opens at, or one it always opens at; "Tile with Yile" opens it on the half of the screen a snapped Yile leaves free). Several windows open at once keep each other's changes.
- **Pictures stay current.** A picture that another program saves over (an image editor, say) is shown again as it is now, at the same zoom.
- **Started without a file**, Yuva opens the folder view, at your home folder, a folder you choose, or wherever it was last (Settings > General > Started without a file).
- **Video playback.** Videos play through libmpv, with a seek bar, volume, looping and more, and appear in the folder view next to your images. Settings > Video > Show videos turns them off. The pointer hides after a moment over a playing video.
- **File size at a glance.** Hover the bottom-left corner to see the file's size. On videos, right-click > **Compress** (or **K**) makes a Discord-sized copy of the whole video with a progress bar in the corner, no Editor needed; Settings can have it copied to the clipboard when done.
- **Follow Yile.** Switched on in a window (right-click a picture, or the button in the folder view and in an empty window), Yuva shows whatever you select in [Yile](https://github.com/YamaKoira/Yile). Only that window, and only until it closes.
- **Same order as Yile.** Settings > Sort by > **Same as Yile** lists each folder the way [Yile](https://github.com/YamaKoira/Yile) shows it: the sort, direction and grouping Yile remembers for that folder (or its default view), and it follows changes made in Yile.
- **Music mode.** Started with sound files (from Yile, or "Open with" Yuva in Explorer), Yuva becomes a music player: cover art, title / artist / album, seek bar, shuffle, repeat and volume, with a queue you can reorder. Sound files can also be listed in the folder view and play like videos (Settings > Video > Include audio files).
- **Clip cutting.** [Yut](https://github.com/YamaKoira/Yut), a video cutter, is built in: the Editor turns the video seek bar into a start/end selector. It only needs ffmpeg (see below).

## Supported image formats

The image decoder is built with support for:

- PNG (including animated PNG decoding, where supported by the decoder)
- JPEG
- GIF
- WebP
- BMP
- TIFF
- ICO
- TGA
- QOI

Yuva also reads EXIF orientation so supported photos display in the expected orientation.

## Getting started

### Linux build

> **Largely untested for now.** Yuva is made and used on Windows. The Linux side builds, passes its tests and has been tried in a virtual Plasma session, but nobody uses it every day yet. Expect rough edges.

Tested target is Arch Linux; other distributions should work too. You need Rust (`sudo pacman -S rust`, or [rustup](https://rustup.rs/)) and a C linker (`sudo pacman -S base-devel`). Then:

```sh
bash build.sh        # full release build (fat LTO: slow to build)
bash build-fast.sh   # nearly as quick to run, much quicker to build (target/fast/yuva)
```

You also need libmpv for video playback (on Arch it comes with `sudo pacman -S mpv`; `libmpv/README.txt` lists other distributions). The executable is created at `target/release/yuva` (or `target/fast/yuva`). libmpv is linked dynamically, so there is nothing to copy next to it.

To install for your user (menu entry, icon, `~/.local/bin/yuva`), run `bash release/install.sh`: it installs the newest of the two builds and asks whether Yuva should be the default app for pictures, videos and music (`--set-default` / `--no-default` skip the questions). The defaults are written to `~/.config/mimeapps.list` directly. `bash release/uninstall.sh` removes it again.

Notes for Linux:

- Drag and drop works on Wayland (Plasma is what it's made for): files drag out of Yuva into Dolphin, browsers and chat apps, and drop into it from anywhere. Yuva does this on winit's own Wayland connection (`src/wl_dnd.rs`), and the clipboard with it; `vendor/egui-winit` is eframe's window layer with one small change that makes that possible.
- While dragging a file out, Ctrl copies and Shift moves. The right-click toggle is for Windows only: Wayland doesn't tell a program about other buttons during a drag.
- "Set as wallpaper" works on Plasma, through its own scripting.
- Plasma: "Start centered" and tiling new windows over a snapped one work through a short KWin script (Wayland apps can't place their own windows).
- The small dialogs (Rename, delete) open inside Yuva's window: Wayland can't keep a separate dialog above Yuva, so it could get lost behind it.
- File dialogs (Browse...) go through `xdg-desktop-portal`, so you need a portal backend for your desktop (KDE, GNOME and most others ship one).
- "Move to Trash" uses the freedesktop trash.
- Logs are written to `~/.local/state/yuva/logs` and settings to `~/.local/share/yuva`.
- The Linux build is compiled with `target-cpu=x86-64-v3` (see `.cargo/config.toml`); delete that line for CPUs from before about 2015.

### Windows build

The repository includes Windows batch scripts. Video playback needs libmpv, so before the first build follow [`libmpv/README.txt`](libmpv/README.txt) once to prepare `libmpv-2.dll` and `mpv.lib`.

1. Install Rust using [rustup](https://rustup.rs/). On Windows, install the required Microsoft C++ build tools if your Rust toolchain requests them.
2. Clone or download this repository.
3. Open the project directory.
4. Run `install.bat`: it builds Yuva (the `fast` profile) and installs it for you, in one go. No administrator rights needed.

To only build it, run `build.bat`. The script runs `cargo build --release` and copies `libmpv-2.dll` next to the executable. The executable is created at:

```text
target\release\yuva.exe
```

You can also build from a terminal in the project directory (then copy `libmpv\libmpv-2.dll` next to the executable yourself):

```powershell
cargo build --release
```

`build.bat` does that and puts `libmpv-2.dll` next to the program in `target\release`. `build-fast.bat` builds the `fast` profile instead (thin LTO: much quicker to build, nearly as fast to run) into `target\fast`; handy while trying things out. Both also copy the program and `libmpv-2.dll` to `release`, so that folder holds whichever you built last.

To run Yuva directly from the command line:

```powershell
.\target\release\yuva.exe
```

Open a specific file by passing its path:

```powershell
.\target\release\yuva.exe "C:\Path\To\image.png"
```

For diagnostic logging, pass `--debug`:

```powershell
.\target\release\yuva.exe --debug "C:\Path\To\image.png"
```

Yuva writes its logs under `%LOCALAPPDATA%\Yuva\logs` (Windows) or `~/.local/state/yuva/logs` (Linux) when that directory is available.

### Installing on Windows

The `release` directory contains `install.bat` and `uninstall.bat` for the packaged application. The installer expects `yuva.exe` beside `install.bat`, copies `libmpv-2.dll` along when it is there (video playback needs it), installs to `%LOCALAPPDATA%\Programs\Yuva` for your own account only (no administrator prompt), registers Yuva with Windows' **Open with** and default-app interfaces for its supported image extensions, videos, and sound files (which open Music mode), so Yuva can be chosen as the default for all of them in Default apps, and creates a Start Menu shortcut.

Versions before 0.7.49 were installed for everyone, in `%ProgramFiles%\Yuva`. The installer offers to remove such a one first; that asks for administrator rights one last time.

To make a release package, run `build.bat` and take `install.bat`, `uninstall.bat`, `yuva.exe` and `libmpv-2.dll` from `release`.

To uninstall, run `uninstall.bat` from the installed application directory. The script removes Yuva's registrations and installed files; it does not change which application you have selected as your default in Windows settings.

## Video playback

Videos play through [mpv](https://mpv.io/) (libmpv, via the `libmpv2` Rust bindings) and show up in the folder view next to your images. Common formats are supported, including MP4, MKV, WebM, MOV, AVI, M4V, WMV, FLV, MPEG and transport streams, subject to the codecs available in your libmpv build.

Playback can be controlled with **Space** (play/pause), **Shift+Left/Right** (seek five seconds), **M** (mute), and the seek bar and volume control that appear when you hover the bottom of the window. Video options such as looping, startup mute, volume, click-to-pause and hardware decoding are in Settings, including **Show videos**, which leaves videos out of the folder view and navigation altogether.

Check the licensing terms of the specific mpv build before redistributing binaries. The repository's `libmpv/README.txt` contains additional setup and licensing notes.

## Music mode

Start Yuva with one or more sound files (MP3, FLAC, WAV, OGG, Opus, M4A, AAC, WMA, AIFF, APE, WavPack, MKA) and it opens in Music mode instead of the image viewer: `yuva song.mp3 other.flac`. With `--queue` the songs are added to the end of the queue instead of played at once. With `--music`, folders can be given too: their songs are played folder by folder in name order (up to 10 levels down and 10 000 songs), which is what Yile's "Play in Yuva" on a folder does.

- The player shows the song's embedded cover (or a drawn note), title, artist and album from its tags, a seek bar, previous / play-pause / next, shuffle, repeat (off / all / this song) and volume. Shuffle, repeat and volume are remembered.
- There is one music player: songs opened while it runs (double-click, "Open with", Yile's "Play in Yuva" / "Add to queue") go to it instead of opening another Yuva. Pictures and videos still open a new window each time.
- Songs that are played go to the top of the queue; the ones that were there stay below and follow. Several opened at once play in name order. Without repeat, playback stops after the last song.
- The queue (on the right, or behind the queue button in a narrow window) is temporary: click a song to play it, drag it to move it, X to remove it. Dropping sound files on the window adds them to the queue.
- Music plays on its own thread, so it carries on to the next song while the window is minimised.
- The keyboard's media keys (play / pause, next, previous, stop) work while the music player runs, whatever window has the focus. On Linux that goes through the desktop (MPRIS), which also shows the song in its own media controls.
- Keys: Space play / pause, Left / Right previous / next song, Shift+Left / Right seek five seconds, Up / Down volume, M mute, Q queue (narrow window), S settings.

Sound files clicked in Yuva's own folder view are a different thing: with **Settings > Video > Include audio files** on, they are listed there (cover art as their thumbnail) and simply play like videos.

## Cutting clips with Yut

[Yut](https://github.com/YamaKoira/Yut) cuts video clips (and can make a Discord-sized copy). It is compiled into Yuva as a library, so there is no separate program to install; it only needs ffmpeg (and ffprobe, which comes with it).

1. Make sure ffmpeg is on your `PATH`, next to `yuva.exe`, or set in Settings.
2. Open a video and click **Editor** (or press **E**). Drag the two handles on the seek bar to choose the start and end, or press **[** and **]** (or the panel's **Start** and **End** buttons) at the playhead. A see-through panel slides up from the bottom with start/end fields, a format choice, H.265, the Discord-sized copy, a `cut` folder, opening the result, copying the result to the clipboard, what to do with the original, a progress bar and Yut's output.
3. To crop the video, tick **Crop the video** in the Editor (or press **C**) and draw the box on the video. Sizes snap to even numbers. **Copy the audio as it is** is on by default.

With the selection covering the whole video (the default, or **Whole video**), nothing is cut: the Discord-sized copy, a format change, H.265, a crop or muting is made straight from the original.

The Editor remembers its options between runs (permanent delete is never remembered).

## Controls

| Input | Action |
|---|---|
| **Left / Right** | Previous / next image |
| **Up** or **Home** | First image in the folder |
| **Down** or **End** | Last image in the folder |
| **Mouse wheel** | Zoom around the cursor |
| **Drag while zoomed in** | Pan the image |
| **F**, **Fit** (top of the right-click menu) or **double-click** | Fit/fill the window with the image |
| **Drag while fitted** | Drag the file out of Yuva (Windows only for now) |
| **Ctrl while dragging** | Copy the file |
| **Shift while dragging** | Move the file |
| **Right-click while dragging** | Toggle between copy and move (Windows; Settings > Dragging out) |
| **K** (video) | Compress: a Discord-sized copy of the whole video, no Editor needed (Settings: copy it to the clipboard when done). Jobs queue up and run one at a time; K again on the same video cancels it |
| **Esc** (jobs running) | Cancel the newest conversion or compression (each panel also has a ✕); with none left, Esc closes Yuva as usual |
| **E** (video) | Open the Editor: cut a clip with [Yut](https://github.com/YamaKoira/Yut). Drag the two handles on the seek bar, or press **[** and **]** at the playhead |
| **Drop a file onto Yuva** | Open the dropped file |
| **R** / **Shift+R** | Rotate right / left and save (JPEG and PNG) |
| **C** | Crop: a box on images (Enter or the Crop button saves, Esc cancels); on videos, the Editor with crop on. Their settings slide up in a panel at the bottom |
| Crop box | Drag to draw a box, drag its edges, corners or the tabs inside them to resize, drag inside to move. **Shift** keeps the shape (a square when drawing), **Ctrl+drag** pans |
| **Insert** | Copy the current file to Favorites |
| **Delete** | Move the current file to the Recycle Bin |
| **Shift+Delete** | Permanently delete the file, after confirmation |
| **F2** | Rename the file |
| **Alt+Enter** | Show file properties |
| **Right-click** | Open the context menu |
| Middle of the left / right side | Click: previous / next image. Right-click: previous / next folder. Not while zoomed in |
| **G** or **Gallery** (top of the right-click menu; in the folder view the **Image** button is in the top-right corner) | Folder view: a list of the folder's sub-folders, images and videos. Click a folder to open it, a file to view it. **Image** button (or G) goes back to the same image; after changing folder it opens that folder's first image |
| Folder view path bar | Click a folder name to jump back to it; click empty space in the bar to type or paste another folder (Enter goes there, Esc cancels) |
| **Up** button / **Backspace** | In the folder view: up one folder |
| Folder view: selecting | **Click** selects, **Ctrl+click** adds or removes, **Shift+click** selects a range, **Ctrl+A** selects all; **double-click** or **Enter** opens |
| Folder view keys | **Up / Down / PageUp / PageDown / Home / End** move (with **Shift**: extend the selection), **F2** rename (files and folders), **Delete** move to trash, **Shift+Delete** delete, **Ctrl+C / Ctrl+X / Ctrl+V** copy, cut and paste files (the system's clipboard, so they go to and from Explorer, Dolphin and Yile), **Ctrl+Shift+N** new folder, **Insert** copy to favorites, **Alt+Enter** properties, **F5** refresh |
| Folder view: right-click | Menu for the selection (files and folders): open, open in new instance, copy to favorites, cut / copy / paste, rotate, open in editor, rename, duplicate, copy or move to a folder, delete / trash, new folder, copy path, show in file manager (Yile when it's installed), properties. On empty space: paste, new folder, refresh |
| Folder changes | The folder on screen is watched: files added, removed or renamed by other programs show up by themselves |
| Folder view: drag | Drag the selected files out of the window (Windows). Hold **Ctrl** to copy instead of move |
| Top edge of the window | Titlebar: fades in over the picture. Drag it to move the window, double-click to maximise |
| **L** or **Lock** in the titlebar | Keep the titlebar showing; the picture moves down below it (remembered) |
| Pin on the image counter | Keep the counter showing until Yuva closes |
| **Esc** with a menu open | Close the menu |
| **S** | Open Settings |
| **F1** | Open the controls reference |
| **Esc** or **middle-click** | Close Yuva |

The built-in **Settings → Controls** page also lists the controls, including the video controls.

## Configuration

Open Settings with **S**. Available options include:

- Yuva's own titlebar (hides over pictures and videos) or the system titlebar, and the image counter.
- Where the folder view opens when Yuva starts without a file: home folder, a fixed folder, or the last folder.
- Solid or checkerboard background, including a custom solid colour in hex format.
- Favorites destination folder.
- Image editor path and video editor path.
- Whether navigation wraps around at the beginning and end of the folder.
- Video options: show videos, include audio files, looping, startup mute, volume, click-to-pause and hardware decoding.
- The right-click copy/move toggle while dragging (Windows).

Settings are saved through eframe's persistence support. Logs are written to `%LOCALAPPDATA%\Yuva\logs` on Windows when logging can be initialized.

## Building from source

Yuva uses Rust 2024 edition. [Yut](https://github.com/YamaKoira/Yut) (the Editor's clip cutter) is a library that Cargo downloads from its GitHub repo by itself, so there is nothing extra to clone. The build scripts run `cargo update -p yut` first, so every build uses the latest Yut; with plain `cargo build`, run that yourself to pick up Yut changes (Cargo.lock keeps the version it got last).

Working on Yut at the same time? Clone it next to Yuva (`GitHub/Yut` beside `GitHub/Yuva`) and uncomment the `[patch]` lines at the end of `Cargo.toml`: Yuva then builds against your local Yut, unpushed changes included.

To build a release executable with Cargo:

```powershell
cargo build --release
```

The build enables the `png`, `jpeg`, `gif`, `webp`, `bmp`, `ico`, `tiff`, `tga`, and `qoi` features of the `image` crate, and the `video` Cargo feature (video playback through libmpv, on by default). That requires the libmpv development/import library at build time and `libmpv-2.dll` at runtime on Windows: follow `libmpv/README.txt` and use `build.bat`. On Linux, install libmpv through your package manager and use `build.sh`.

## License

Yuva is licensed under the **MIT No Attribution (MIT-0)** license. See [`LICENSE`](LICENSE).

## Project status

Yuva is under active development. Behaviour and features may change between versions.
