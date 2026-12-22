# Capybara's D2 Editor

A portable, single-file editor for Diablo II `.ds1` maps and DC6/DCC sprites,
for Windows and Linux. It reads the game's MPQs read-only, never writes to the
game folder, and keeps everything it writes in a `capybara\` folder next to
the program.

The map editor's interface, layout and many of its map-editing features follow
[**DS1 Studio**](https://github.com/RoofooEvazan/ds1-studio) by RoofooEvazan
(fork: [D2R-Gimli/ds1-studio](https://github.com/D2R-Gimli/ds1-studio)). All
credit for that design goes to its author; go check it out.

<!-- screenshot: the Map Editor with a town map open, the Maps list on the left and Layers/Properties on the right -->

## System requirements

- Windows 10 or 11, 64-bit, with a graphics driver that supports Vulkan or
  DirectX 12.
- Or Linux, x86-64, with glibc 2.35 or newer (Ubuntu 22.04, Linux Mint 21,
  Debian 12, Fedora 36 and later), an X11 or Wayland desktop (Wayland runs
  through XWayland) and a Vulkan driver. See [Linux](#linux).
- A Diablo II install (classic 1.13c/1.14d, or Median XL). It is only read.

## Features

![The whole program: map list, map view and Tiles browser](docs/images/program.png)

![The Map Editor zoomed in on the Rogue Encampment](docs/images/map-editor.jpg)

![The Sprites editor painting an inventory graphic](docs/images/sprite-editor.png)

- **Map editing.** Textured map view that draws tiles in DS1Edit's order. Box,
  lasso, tile-ID and "select identical" selection, paint, erase, eyedropper,
  and object move/delete. Copy and paste across maps with a conflict preview.
  You can move a selection between layers (for example Wall 1 to Wall 3), and
  the editor adds the target layer if the map lacks it. Also flags, resize,
  layer actions, and unlimited undo/redo for each map.
- **Objects and NPCs.** Objects and NPCs drawn and animated on the map,
  placement, properties, NPC path editing, and import of DS1Edit's `.ini`
  mappings.
- **Sprites mode.** A DC6/DCC/COF viewer with palettes, gamma, COF layers and
  playback. A converter that imports and exports PNG, BMP, GIF and PCX,
  including batch conversion of whole folders. A palette-locked sprite editor
  with gradient, shading, outline, selections, frames, onion skin and a DCC
  cell check.
- **Palette tools.** Convert tiles and sprites (DT1, DC6, DCC) to another
  act's or UI palette with an adjustable colour plan, overrides, before/after
  preview and batch, and a per-file palette memory that warns before art is
  saved under the wrong palette.
- **New tiles.** Make floors, roofs, shadows and walls of any orientation
  and height, blank or from a picture, with a live preview on the map's cell,
  and add them to the map's own DT1 in one step; change an existing tile's
  shape (taller wall, other orientation, floor <-> roof). AI assistants can
  do the same through the MCP tools (`create_tile`, `import_tile_image`, ...).
- **Tile browser and search.** A background index of every tile and sprite in
  the profile, a Tiles browser with thumbnails, favorites, recents and saved
  searches, and Ctrl+K search with filters such as `type:floor color:green`.
- **History.** Autosave, named checkpoints, a timeline with a visual diff and
  restore, retention limits and optional git milestones, all in
  `capybara\history\`.
- **Median XL support.** Reads Median XL's split `medianxl-*.mpq` archives on
  top of its own base MPQs, and its compiled `.bin` tables (no `.txt` needed).
- **Command line.** The same exe renders maps to PNG, lists maps and
  profiles, and lists, reads and extracts files of MPQ archives (also as MCP
  tools for AI assistants) without opening a window. It works before the window has ever been
  opened, because it writes the default profiles itself. See
  [docs/cli.md](docs/cli.md).
- **Loading screen.** Diablo II's door-opening animation with a capybara in
  the door while the game data loads. Click or Esc skips it, and Settings can
  turn it off.

## Planned

Not built yet; planned for a later version.

- **Animated GIF import.** Every frame of a GIF comes in, not only the first:
  GIF to an animated DC6/DCC in the Converter, and animated floor tiles (water,
  lava and the like) from a GIF.
- **New monster from GIFs.** Build a monster's graphics from one GIF or frame
  folder per animation (stand, walk, attack, get hit, death, ...) and per
  direction. A monster can face one way only (fine for ghosts, blobs and
  other shapeless creatures), or have its east-facing views mirrored from the
  west-facing ones. The tool writes the DCC files, the COF files,
  `animdata.d2` and the `monstats`/`monstats2` rows, based on an existing
  monster, with a preview of it turning before anything is saved.

## Portable layout

```
CapybarasD2Editor.exe
capybara\
  config.toml          settings, recent maps, tile-set overrides
  layout.json          Map Editor panel layout
  layout-sprites.json  Sprites panel layout
  profiles\<id>.toml   one game profile per file
  saves\<profile>\     your edited files, mirroring game paths, plus CHANGED.txt
  history\<profile>\   snapshots of every save
  cache\               asset index and name lists (safe to delete; rebuilt automatically)
  crash.log            details of a crash, if one ever happens
```

Copy or zip the folder to move your whole setup.

## Quick start

1. Put `CapybarasD2Editor.exe` in a folder you can write to, for example
   `C:\Tools\Capybara\`. Don't use `C:\Program Files\`: the editor must be
   able to create `capybara\` next to the exe, and it shows an error and
   stops if it can't.
2. Start it. On the first run it creates `capybara\` and writes a profile for
   each install it finds: Diablo II in `C:\Program Files (x86)\Diablo II` or
   wherever its installer recorded it becomes the `vanilla` profile, and a
   Median XL install it recognises becomes the Median XL profile.

   If your game is somewhere else, use **File > Add game install...** and
   pick its folder (see the [user guide](docs/user-guide.md#game-profiles)).
3. Pick a profile in the **Profile** box on the menu bar. Opening a profile
   takes a few seconds; progress shows in the status bar.
4. Click a map in the **Maps** panel. Type in **Filter** to narrow the list,
   for example `town`.
5. Edit, then press **Ctrl+S**. The map is written to
   `capybara\saves\<profile>\data\global\tiles\...` and its game path is added
   to `capybara\saves\<profile>\CHANGED.txt`.
6. Pack the changes yourself. The editor never writes MPQs. Use
   **File > Open saves folder**, then drag the `data` folder into your MPQ
   editor: the paths already match. `CHANGED.txt` lists exactly the files
   to pack.
7. After packing, use **File > Mark as packed** to empty `CHANGED.txt`.

Maps you have saved open from `capybara\saves\` from then on, because saves
override the game archives.

If the editor ever stops with an error message, the details are in
`capybara\crash.log`; please include that file in a bug report.

The full manual is [docs/user-guide.md](docs/user-guide.md).

## Linux

Download `CapybarasD2Editor-<version>-linux-x86_64.tar.gz` and unpack it in a
folder you own, for example `~/Apps`:

```
mkdir -p ~/Apps && tar -xzf CapybarasD2Editor-*-linux-x86_64.tar.gz -C ~/Apps
~/Apps/CapybarasD2Editor-*-linux-x86_64/CapybarasD2Editor
```

The folder holds the program `CapybarasD2Editor`, the documents, the
capybara icon and `install-desktop-entry.sh`. Run that script once to add the
editor to your application menu (for your user only; `--remove` takes it out
again, and run it again if you move the folder).

What it needs from the system (present on any desktop install; the names are
Ubuntu/Mint/Debian packages):

- a Vulkan driver: `mesa-vulkan-drivers` for AMD and Intel, or the NVIDIA
  driver, plus the loader `libvulkan1`;
- X11 libraries `libx11-6`, `libx11-xcb1`, `libxcursor1`, `libxi6`,
  `libxkbcommon0` and `libxkbcommon-x11-0` (a Wayland session runs the
  editor through XWayland);
- `zenity` for error messages, and `xdg-desktop-portal` with a desktop
  back-end (or `zenity`) for the file and folder pickers;
- glibc 2.35 or newer. Nothing else is linked.

Like the Windows exe, it keeps everything it writes in `capybara/` next to
the program, so the unpacked folder must be writable (your home folder is;
`/opt` or `/usr/local` are not). A symbolic link to the program, for example
in `~/.local/bin`, still uses the `capybara/` next to the real file. To keep
the data somewhere else, set `CAPY_HOME` to that folder. When you unpack a
newer version into a new folder, move the old `capybara/` folder into it (or
point `CAPY_HOME` at it) to keep your settings, saves and history.

The game itself usually lives in a Wine prefix. On the first run the editor
reads the Diablo II install path from the registry files of the prefixes it
finds (`$WINEPREFIX`, `~/.wine`, the folders in `~/Games` that Lutris
creates, Bottles' bottles and the Median XL launcher's `~/.d2launcher`) and
writes the default profiles from them. File names are matched
ignoring case, as the game does, so `D2DATA.MPQ` and `Data/Global/...` work.
Anywhere else, use **Home > Add game...** and pick the folder that holds
`d2data.mpq`.

## AI assistants (MCP & agent skill)

The same executable runs a stdio Model Context Protocol (MCP) server so AI
coding assistants (Claude Code, Codex, T3 Code, and other MCP clients) can
read MPQs, query `.txt` Excel tables and `.tbl` strings, inspect and render
sprites, analyze crash logs, and edit `.ds1` maps and `.dt1` tiles without
writing ad-hoc extraction scripts.

Two server modes are supported (use `CapybarasD2Editor.exe` on Windows or
`CapybarasD2Editor` on Linux):

- **Full profile mode (`mcp --profile <id>`)** loads a configured game profile
  (including `capybara/saves/<profile>` overrides) and exposes all MPQ, table,
  sprite, diagnostic, and map/tile editing tools.
- **Standalone MPQ mode (`mcp` or `mcp --mpq <file.mpq>`)** requires no game
  profile; point it at a single `.mpq` archive or omit `--mpq` to inspect
  archives passed per tool call.

Add either (or both) to your MCP client configuration:

```json
{
  "mcpServers": {
    "capybara": {
      "command": "/path/to/CapybarasD2Editor",
      "args": ["mcp", "--profile", "vanilla"]
    },
    "capybara-mpq": {
      "command": "/path/to/CapybarasD2Editor",
      "args": ["mcp", "--mpq", "/path/to/patch_d2.mpq"]
    }
  }
}
```

### Agent skill (`d2-mpq`)

The repository includes a ready-to-use agent skill at
[skills/d2-mpq/SKILL.md](skills/d2-mpq/SKILL.md) that teaches AI assistants to
use Capybara's MCP tools and CLI automatically for Diablo II tasks.

- **Claude Code / Codex / T3 Code:** copy the `skills/d2-mpq` directory into
  your skills folder (for example `~/.claude/skills/d2-mpq` or a project's
  `.claude/skills/d2-mpq`), or point your assistant's skill loader at
  `skills/d2-mpq/SKILL.md`.
- Game folders are always read-only; any map or tile edits made through MCP
  are written to `capybara/saves/<profile>` with `CHANGED.txt` and history
  snapshots.

## Building from source

On Windows you need Rust 1.99 or newer (stable, `x86_64-pc-windows-msvc`) and
the MSVC build tools with the Windows SDK. On Linux, Rust 1.99 or newer and a
C compiler (`build-essential`) are enough.

```
cargo build --release -p capy-app
```

The exe is `target\release\CapybarasD2Editor.exe` (on Linux
`target/release/CapybarasD2Editor`); `scripts\build-release.ps1` builds,
checks and zips a Windows release, `scripts/build-release.sh` the Linux
archive (and, cross-built, the Windows zip; see
[docs/release-checklist.md](docs/release-checklist.md)). The build embeds the icon and version
information with `rc.exe` from the Windows SDK; without it the build still
succeeds and prints a warning. For development, use the faster-linking dev
feature (never for release builds):

```
cargo run -p capy-app -F dev
```

## Credits

Capybara's D2 Editor owes its understanding of the file formats to Paul
Siramy's win_ds1edit and Ben Ethington's DS1Edit. The map editor's interface,
layout, themes, shortcuts and editing tools follow RoofooEvazan's
[DS1 Studio](https://github.com/RoofooEvazan/ds1-studio). Its icon and loading screen
come from the author's earlier Median XL Capybara Editor. See [NOTICE](NOTICE) for
full credits and third-party licenses. Diablo II is the property of Blizzard
Entertainment, and Median XL belongs to its authors. Neither game is
distributed with this program; the loading screen's door animation and font
are read from your own game files.

## License

MIT. See [LICENSE](LICENSE).

Third-party licenses for everything bundled in the Windows exe and the Linux
binary: [THIRD-PARTY-LICENSES.md](THIRD-PARTY-LICENSES.md).
