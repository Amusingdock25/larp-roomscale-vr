# VR mod (unofficial) on top of larp

Room-scale VR for the Xbox Series build **1.0.2.1** of Grand Theft Auto VI, running on Linux through
[larp](https://github.com/larpcity/larp) (a VIctory-derived compatibility layer) under Proton, with an OpenXR headset
through [Monado](https://monado.freedesktop.org/). Tested with a Valve Index on CachyOS (KDE Plasma, Wayland) and an
AMD RX 7900 XTX (RADV).

> **Unofficial fan project.** Not affiliated with, endorsed by or supported by Rockstar Games, Take-Two Interactive,
> the larp project or the VIctory project. **This repository contains no game files, no game code, no game assets and
> no keys.** You need your own copy of the game that you own. This project does not explain or help with obtaining,
> dumping or decrypting it, and issues asking for that will be closed. Single-player only.

> **Your game progress is stored inside this folder** (`vr-mod/data/larp/saves/`). Deleting or re-cloning the
> repository deletes it. `tools/run.sh` backs it up outside the folder on every start, but read
> [Your saves](#your-saves-read-this-before-you-delete-or-reinstall-anything) before you reinstall anything.
> Coming from plain larp? Your old saves are in larp's own folder, not lost: see the same section.

## What's new (2026-12-14)

- **Based on a newer larp** (upstream `c962e84`, 1,600+ commits newer than `ecbd66e`): faster. VR first person
  ~13.5 ms per game frame instead of ~15, walking through town ~20 ms instead of ~21.5, with fewer long frames;
  flat ~3 % faster normally and ~10 % in heavy scenes (measured: [Performance](#performance)). After updating, **the
  first start compiles shaders again** (larp's shader translation changed), like a first start.
- **Crouch by crouching:** unarmed on foot, lower your head ~30 cm below your standing height and your character
  crouches; stand up and they stand. Menu: Body, "Crouch when you crouch".
- **Walking direction** (menu: Comfort): the left stick moves relative to the game's camera (as before), where you
  look (`head`), or where your left controller points (`hand`).
- **Car doors by hand are on by default:** squeeze the grip on a car's front door and pull it open to get in; inside,
  squeeze at the door and push to get out (Y still works).
- The game's screen vignette (darkened lens edges), film grain and lens flares are off in VR.
- The world no longer runs too fast when the game runs above 30 fps (the game's own frame-rate cap is lifted with
  the frame limiter), and larp's new automatic Safe Mode no longer turns frame generation off after a crash.

## How it works, and why you need nothing from anyone else

- **Your exe is never modified.** larp loads your own `game_scarlett_master.exe` and the VR code hooks it **in memory
  while it runs**. Nothing in your game folder is written (the sandbox mounts it read-only).
- **What the mod ships about the game** is the kind of thing mods normally carry: a list of addresses (where the camera,
  skeleton and player data live in build 1.0.2.1; `crates/larp-game/src/title_offsets.rs`), a few field offsets, and
  short byte patterns that find those addresses again (`tools/sigscan-patterns.json`). No code, text, shaders, models
  or other data from the game are included.
- **`tools/verify-exe.sh` checks your own exe locally.** It finds every address the mod uses in *your* copy by those
  patterns, requires exactly one match each, and confirms they are the addresses built into the mod. It reads your
  exe and writes only `data/larp/cache/title-offsets.txt` (addresses plus your exe's hash). Nothing is downloaded or
  sent anywhere. The reverse engineering behind the addresses was done once by the authors; you do not need any
  reverse-engineering tools.
- **Hash-gated.** larp only runs builds it knows (it checks the exe's BLAKE3), and the offsets file is only used if its
  hash is the hash of the exe being run, so a file made for another build can never move a hook.
- **Sandboxed, no network.** The game runs in a bubblewrap sandbox with an empty network namespace (no internet, no
  D-Bus, no X11, no Steam IPC, no access to your home folder). `tools/sandbox-selftest.sh` proves it. Monado and WayVR
  get their own no-network sandboxes too.

## What you need

| | Where it goes (all inside `vr-mod/`, ignored by git) | Where to get it |
|---|---|---|
| **Your own game folder**, build 1.0.2.1, with `game_scarlett_master.exe` beside the game's other files | `vr-mod/game` (a link to your folder), or `GAME_DIR=/path` | your own copy |
| Linux with Wayland, bubblewrap, python3, git; AMD GPU with Mesa/RADV recommended (16 GB+ VRAM) | system | your distro |
| `proton-cachyos-native` (CachyOS package; another path: `PROTON_SRC=`) + a C toolchain for the wineserver build | system | CachyOS repos |
| vkd3d-proton: `d3d12.dll`, `d3d12core.dll` (x64; tested: Proton Experimental 11.0-20261112) | `vr-mod/deps/vkd3d-proton/` | your Proton Experimental install (`files/lib/wine/vkd3d-proton/x86_64-windows`) or a [vkd3d-proton release](https://github.com/HansKristian-Work/vkd3d-proton/releases) |
| Microsoft `d3dcompiler_47.dll`, `dxil.dll` (x64) | `vr-mod/deps/ms-d3d/` | the Windows SDK, e.g. the `Microsoft.Windows.SDK.CPP` NuGet package, `c/Redist/D3D/x64/` (tested 10.0.28000.2705) |
| AMD FidelityFX SDK 4.1.1 DLLs: `amd_fidelityfx_loader_dx12.dll`, `amd_fidelityfx_upscaler_dx12.dll`, `amd_fidelityfx_framegeneration_dx12.dll` (signed) | `vr-mod/deps/fidelityfx/` | AMD's [FidelityFX SDK](https://github.com/GPUOpen-LibrariesAndSDKs/FidelityFX-SDK) release, or a game that ships 4.1.1 |
| DirectXShaderCompiler for Linux: `dxc`, `libdxcompiler.so`, `libdxil.so` (1.9) | `vr-mod/deps/dxc/`, **all three side by side** (not in `bin/` and `lib/` subfolders) | a [DirectXShaderCompiler release](https://github.com/microsoft/DirectXShaderCompiler/releases) (Linux archive: take `bin/dxc` and `lib/*.so` out of it) |
| rustup + `cargo install --locked cargo-xwin` | `~/.cargo`, `~/.rustup` | rustup.rs |
| `b3sum` (for `verify-exe.sh`'s hash) | system | `pacman -S b3sum` |
| OpenXR headset (Valve Index tested; Lighthouse via your SteamVR install or libsurvive) | | |

The third-party DLLs are not in this repository because their licences do not allow us to redistribute them; you
fetch your own copies. The checksums of the tested versions are at the end of this file.

## Where every file goes

Everything lives in **one folder, your clone of this repository**. Run every command from `vr-mod/`. Nothing goes in
your game folder, and nothing goes in Proton's or Steam's folders.

```
larp-roomscale-vr/                      <- git clone https://github.com/Amusingdock25/larp-roomscale-vr
├── crates/ ...                         larp's source with the VR mod (you do not touch it)
├── target/x86_64-pc-windows-msvc/release/larp.exe     <- made by tools/build-larp.sh
└── vr-mod/                             <- cd here; run everything from here
    ├── README.md  vr.conf.example  tools/
    ├── game -> /path/to/your/game      a LINK to your game folder (the folder that directly holds
    │                                   game_scarlett_master.exe); or set GAME_DIR=/path instead
    ├── deps/                           you put four folders here; the build scripts make the rest
    │   ├── vkd3d-proton/   d3d12.dll  d3d12core.dll
    │   ├── ms-d3d/         d3dcompiler_47.dll  dxil.dll
    │   ├── fidelityfx/     amd_fidelityfx_loader_dx12.dll  amd_fidelityfx_upscaler_dx12.dll
    │   │                   amd_fidelityfx_framegeneration_dx12.dll
    │   ├── dxc/            dxc  libdxcompiler.so  libdxil.so        (flat, no subfolders)
    │   └── proton-cachyos-victory/  build/  monado/  wayvr/  src/   <- made by the tools/ scripts
    └── data/larp/                      made on the first start: the game's state
        ├── vr.conf                     your settings (optional, copy of vr.conf.example)
        ├── saves/7952987A/saves/       <- YOUR GAME PROGRESS (see "Your saves")
        ├── prefix/  cache/  vkd3d-cache/  mesa-cache/   Wine prefix and shader caches (can be deleted)
        └── logs/latest.txt             the last run's log
```

`deps/`, `data/` and `game` are ignored by git: `git pull` never touches them, but **deleting the clone deletes them**,
your saves included. Read "Your saves" before you delete anything.

Check the layout in one go (from `vr-mod/`; every line must print a path, none "No such file"):

```sh
ls game/game_scarlett_master.exe deps/vkd3d-proton/d3d12.dll deps/vkd3d-proton/d3d12core.dll \
   deps/ms-d3d/d3dcompiler_47.dll deps/ms-d3d/dxil.dll deps/fidelityfx/amd_fidelityfx_loader_dx12.dll \
   deps/fidelityfx/amd_fidelityfx_upscaler_dx12.dll deps/fidelityfx/amd_fidelityfx_framegeneration_dx12.dll \
   deps/dxc/dxc deps/dxc/libdxcompiler.so deps/dxc/libdxil.so
```

## Setup (once)

In order, from the repository root (each step must succeed before the next):

```sh
cd vr-mod
ln -s /path/to/your/game-folder game          # or export GAME_DIR=/path/to/your/game-folder
# put the DLLs and dxc into deps/ as in the table above
tools/verify-exe.sh                           # must end with "OK: your exe matches ..."
tools/build-wineserver.sh                     # Wine's server with the view-tree patch (big speed-up), then:
tools/setup-proton.sh                         # a patched copy of proton-cachyos in deps/ (no FSR download, no Steam stub)
tools/build-larp.sh                           # larp with the VR mod -> ../target/x86_64-pc-windows-msvc/release/larp.exe
tools/build-monado.sh                         # the OpenXR runtime, from source
tools/build-wayvr.sh                          # optional: desktop overlay in VR
tools/sandbox-selftest.sh                     # must print ALL PASS
cp vr.conf.example data/larp/vr.conf          # optional: your settings (mkdir -p data/larp first)
```

Re-run `tools/build-wineserver.sh && tools/setup-proton.sh` after every proton-cachyos package update (the server
protocol must match). The build, Monado and WayVR steps clone and fetch sources from their public git repositories;
everything else runs offline.

## Play

```sh
HEADSET=1 tools/vr.sh            # terminal 1: Monado (+ WayVR); leave it running
VR=1 tools/run.sh                # terminal 2: the game in VR
# or both at once:  HEADSET=1 tools/vr.sh play
```

Without `HEADSET=1`, Monado runs a simulated headset in a window (for testing). `tools/run.sh` without `VR=1` plays
flat. The first start compiles shaders for a long time; later starts are fast. Logs: `data/larp/logs/latest.txt`.

`VR=1` defaults: FSR upscaling at "performance" (it also gives the depth used for the second eye), FSR frame
generation, 2560x1440, the game's motion blur off. The desktop window shows a steady 16:9 spectator view.

In the headset: stand or sit; about 2 s after play starts the view recentres where you look (F9 recentres again).

**VR settings menu:** hold the centre of the left trackpad for half a second (Touch/WMR: the Menu button; keyboard:
F1). Point with either hand and pull the trigger. Changes apply at once and are remembered
(`data/larp/cache/vr-settings.txt`). Pages: comfort, view, controls, guns, body, controller diagrams for each hand, and
Reset: recentre and **calibrate height** (stand or sit the way you play, then Do it). A short press of the trackpad
centre pauses the game. Look at the back of your left wrist for a small controls card.

### Controls (Valve Index)

| | left controller | right controller |
|---|---|---|
| stick | move (click: sprint) | turn; **down** = weapon wheel (point at a slot, let go), **up** = cover |
| trigger | aim (where your right hand points: laser) / brake | shoot / accelerate |
| grip | grab the car's steering wheel (turn it like a real one) | the same |
| A / B | melee / interact (get in and out of cars) | jump / crouch, reload (or crouch for real) |
| trackpad | d-pad (up: phone), centre: pause (hold: VR settings menu) | hold: first/third person |

On-screen prompts name these buttons: `RA`/`RB` = right A/B, `LA`/`LB` = left A/B, `Rv`/`R^` = right stick down/up
(Oculus Touch or WMR controllers: `LARP_PROMPTS=xbox` for the stock Xbox pictures).

Gestures: swing a fist to punch; bring the left hand up to the gun from below to reload; hold the left hand ahead of
the right for a two-handed aim; squeeze the right grip at your right hip to draw the pistol (again to put it away);
punch a locked car's window to smash it; to hotwire, hold both hands together under the steering wheel, squeeze both
grips and twist. The game's interface sits on a panel in front of you that follows lazily; cutscenes, cinematic
cameras, loading and menus play on a big screen in a dark room. Getting in/out of cars, vaults and falls fade the view
briefly (comfort). The character's chest turns with you past ~40 degrees, the gun lies on your aim with the laser from
its muzzle, and each shot kicks the gun with a pulse in the controller. Car doors: squeeze the grip on a front door
and pull it open to get in; inside, squeeze at the door and push to get out (menu: Controls). Crouch for real
(unarmed, on foot; your head ~30 cm down) and your character crouches; stand up to stand (with a gun out B reloads,
so a real crouch does nothing there).

### Settings outside the menu

`data/larp/vr.conf` (template `vr.conf.example`): one `KEY=value` per line, parsed, never run. Values saved from the
menu win over the file; a variable on the command line wins over both. Examples: `VICTORY_VR_BLINK=0` (no comfort fade),
`VICTORY_VR_SNAP=30` (snap turn), `VICTORY_VR_VIGNETTE=0.6`, `VICTORY_VR_HUD=head`, `VICTORY_VR_WHEEL_GAIN=0.7`,
`VICTORY_VR_EYE_OFFSET=-0.05`, `VICTORY_VR_SCREEN_BLUR=1`, `VICTORY_VR_MOVE=hand`, `VICTORY_VR_CROUCH=0`,
`VICTORY_VR_CROUCH_DROP=0.35`, `VICTORY_VR_SCREEN_FX=1` (keep the game's vignette, grain and flares), `FG=0` (no frame
generation: less latency).

## Your saves (read this before you delete or reinstall anything)

**Where they are:** `vr-mod/data/larp/saves/7952987A/saves/` inside your clone. That is the only place the VR mod's
game reads and writes progress (`tools/run.sh` points larp there). Under it: `0009000000000001/<config>/<save>~<hash>/v<N>/`.

**Automatic backups (since 2026-12-11):** every `tools/run.sh` start first copies that folder to
`~/.local/share/larp-roomscale-vr/save-backups/saves-<date>-<time>/`, **outside the clone**, and keeps the newest 20.
`SAVE_BACKUP_KEEP=50` keeps more, `SAVE_BACKUP_DIR=/path` puts them elsewhere, `SAVE_BACKUP=0` turns it off. The saves
are small (about 1 MB).

**How progress gets lost, and how not to lose it:**

- **Deleting the clone, re-cloning it, or `git clean -x`/`-fdx` deletes `vr-mod/data/`, your saves with it.** git
  does not track them, so git cannot bring them back. To start over, keep `vr-mod/data/larp/saves/` (move it out
  first, put it back after), or restore from the backups above. `git pull` is safe: it never touches `data/`.
- **"My saves are gone" after switching from plain larp (flat) or another setup:** they are most likely not gone, they
  are in that setup's folder. Plain larp keeps them in `%LOCALAPPDATA%\larp\data\7952987A\saves`: on Linux under
  Proton/Wine that is inside that prefix, `.../drive_c/users/steamuser/AppData/Local/larp/data/7952987A/saves`
  (or under your Wine user name). Another clone of this repository has its own `vr-mod/data/larp/saves`. Search for
  them all:
  ```sh
  find ~ /mnt /media /run/media -type d -path '*7952987A/saves' 2>/dev/null
  ```
  **Deleting a Wine/Proton prefix deletes plain larp's saves**, because they are inside it. Copy them out first.
- **Moving saves into the VR setup** (the game must not be running): copy the *contents* of the `7952987A/saves`
  folder you found into `vr-mod/data/larp/saves/7952987A/saves/`, for example
  ```sh
  mkdir -p data/larp/saves/7952987A/saves
  cp -a /path/you/found/7952987A/saves/. data/larp/saves/7952987A/saves/
  ```
  The `0009000000000001` folder name is the same in every larp build, so plain larp's saves load as they are. (Saves
  from the console itself, or from other compatibility layers, are not tested.)
- **Restoring a backup** (game not running): move the current folder aside, then copy the backup in:
  ```sh
  mv data/larp/saves/7952987A/saves data/larp/saves/7952987A/saves.broken
  cp -a ~/.local/share/larp-roomscale-vr/save-backups/saves-<date>-<time> data/larp/saves/7952987A/saves
  ```
- **Before you change your setup, make your own copy:** `cp -a data/larp/saves ~/gta6-saves-$(date +%F)`.
- **What can be deleted safely** to fix a broken start: `data/larp/prefix/` (Wine prefix, rebuilt on the next start),
  `data/larp/cache/` (offsets file: re-run `tools/verify-exe.sh`; menu settings `vr-settings.txt` live here too),
  `data/larp/vkd3d-cache/`, `data/larp/mesa-cache/` (shader caches: the next start compiles for a long time),
  `data/larp/logs/`, all of `deps/` (re-run the setup steps). **Not** `data/larp/saves/`.
- **Never type `rm -rf vr-mod/game/`** with the trailing slash: `game` is a link to your real game folder, and the slash
  makes `rm` go into it. To remove only the link: `rm vr-mod/game` (no slash). Your game folder itself is never written
  by the mod (the sandbox mounts it read-only).

**Can the mod itself destroy saves?** We checked (2026-12-11): the VR code never opens the save folder. Saving is
larp's own code, and it is crash-safe: each save is written as a new version folder, flushed to disk, and switched in by
one rename; a crash, a kill or `run.sh`'s automatic relaunch leaves the previous complete save (at worst the save that
was being written is missing). The risk was that the saves sat inside the clone without a warning or a backup; that is
what the backups and this section are for.

## Performance

Measured on the authors' PC (Ryzen 7 9800X3D, RX 7900 XTX 24 GB, RADV; CachyOS) with the `VR=1` defaults (2560x1440,
FSR performance, FSR frame generation), on Monado's simulated headset, game frame times (5 s medians), this release
against the previous one (larp `ecbd66e`) in alternating runs:

| where | this release | previous | game fps now | pictures/s with frame generation (both eyes each) |
|---|---|---|---|---|
| first person, standing in a parking lot | ~13.5 ms | ~15 ms | ~74 | ~145 |
| a cinematic camera (idle) | ~19 ms | ~20.7 ms | ~53 | ~105 |
| walking from the lot out into town (median) | ~20 ms | ~21.5 ms | ~50 | ~100 |
| the same walk, slowest 1 % of frame intervals | ~23 ms | ~26 ms | | |

So expect about **45-75 game fps** (about 90-145 pictures per second with frame generation), lower in busy streets
and while driving fast. Not measured: the real Index compositor's own timing. Plain flat larp on the same PC runs at
~13.8 ms (~72 fps) at a quiet spot, ~17.6 ms in a heavy view. For less latency at the cost of smoothness: `FG=0`.
Logs show the times: `grep -a "ms/frame" data/larp/logs/latest.txt | tail` (one line per 5 s).

## Troubleshooting

- **Cannot delete the folder** ("Permission denied", "Directory not empty"): first make sure nothing still runs from
  it (close the game and `tools/vr.sh`; `pgrep -af 'larp|wine|monado|wayvr'` must list nothing of it). Some copied files
  are read-only; give yourself write permission, then delete (saves first! see "Your saves"):
  `chmod -R u+w vr-mod/deps vr-mod/data && rm -rf vr-mod/deps vr-mod/data`. Do not use `sudo`: nothing here is owned
  by root, and `sudo rm -rf` with a wrong path does real damage.
- **Starting over cleanly without losing progress:** copy `vr-mod/data/larp/saves` out, delete or re-clone, run the
  setup again, copy it back (see "Your saves").
- Linux only: this mod and its scripts (bubblewrap, Monado, Proton) do not run on Windows.

- `verify-exe.sh` fails: your exe is not build 1.0.2.1 (or is damaged). See "Other builds".
- "monado-service is not running": start `tools/vr.sh` first and wait for "Monado up".
- larp crashes or hangs on the loading screen in the first minutes of a few % of launches: `run.sh` relaunches it
  automatically (twice at most; `NORETRY=1` turns that off).
- VR suddenly runs at ~22 game fps after a crash: larp's automatic Safe Mode (frame generation off). `run.sh` turns it
  off (`LARP_SAFE_MODE=0`); if you start larp another way, set that yourself.
- Output sizes with a 4:3 aspect crash the game at start: keep a 16:9 `LARP_RESOLUTION`.
- Black 3D world: the Microsoft D3D DLLs are missing or the wrong version.

## Other builds

The addresses are those of build 1.0.2.1. larp itself only runs builds in its own table, so other builds are not
supported. `tools/verify-exe.sh` on another build prints which addresses it could not find. If you have the
skills to find them in your own copy, new byte patterns are welcome as contributions: send addresses and patterns
(as in `tools/sigscan-patterns.json`: short, the minimum unique run of instructions), never code, text or data copied
out of the game.

## Building the interface assets

`crates/larp-gpu/src/vr/ui_font.bin` (Noto Sans, SIL OFL 1.1, baked at the drawn sizes) and `ui_icons.bin`
(controller diagrams drawn by script) are generated: `python3 tools/vr-ui-atlas.py` (needs Pillow and the Noto fonts
in `/usr/share/fonts/noto`) and `python3 tools/vr-ui-icons.py`.

## Sandbox

`tools/lib/sandbox.sh` is the whole sandbox definition (read it; it is short). The game process gets: read-only
`/usr`, `/etc`, `/sys`, your game folder, the Proton copy and `data/larp/bin`; read-write only `data/larp/*`; the GPU,
`/dev/ntsync`, controllers; the Wayland socket and PipeWire; with `VR=1` also Monado's socket. No network namespace
is shared. Re-run `tools/sandbox-selftest.sh` after changing it.

## Licence and credits

GPL-3.0-or-later, like larp (see `../LICENSE`). Third-party notices: `NOTICE.md`.

## Checksums of the tested third-party files (SHA-256)

```
02297beedd285e822d3a64f314cf00faf378dcec0edc47ff0c4dd71b3a8c2f18  amd_fidelityfx_framegeneration_dx12.dll
e2d85aa05a9bd9ed8b38935fdf5199372cca6f74c12015143bb6f945ee1608aa  amd_fidelityfx_loader_dx12.dll
d0dcccc74a43c44ba435b7a369b456e0970d8a4464e4bd683119b374f2c9fb46  amd_fidelityfx_upscaler_dx12.dll
fc2bbef02509fb11c334cc96dd211f64def94bb7b4eb82082a4808e6e0549543  d3d12.dll       (vkd3d-proton, Proton Experimental 11.0-20261112)
9356501320114773be279506644aabd9a1717ff451d480ac802a4fd4e94b2576  d3d12core.dll
```
