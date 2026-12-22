---
name: d2-mpq
description: >-
  Use Capybara's D2 Editor MCP server and CLI for all Diablo II and Median XL
  asset inspection, data queries, diagnostics, and map/tile editing. Trigger
  whenever working with Diablo II MPQ archives (.mpq), Excel data tables
  (.txt/.bin), string tables (.tbl), sprites (.dc6, .dcc, .cof), maps and
  tilesets (.ds1, .dt1), or Diablo II crash logs. Never write or compile
  throwaway Python, C, or Rust scripts to parse or extract MPQ archives or D2
  binary formats when Capybara is available.
---

# Diablo II Asset, MPQ, and Map Workflow (`d2-mpq`)

## Golden Rule

**Never write ad-hoc Python, C, Rust, or shell scripts to parse, unpack, or
inspect Diablo II `.mpq`, `.tbl`, `.dc6`, `.dcc`, `.cof`, `.ds1`, or `.dt1`
files when Capybara's D2 Editor MCP server or CLI is available.**

Capybara already implements full Diablo II / Median XL MPQ archive resolution
(including overlay priority and split `medianxl-*.mpq` archives), Excel `.txt`
parsing, `.tbl` string lookup, binary format inspection, sprite rendering,
crash log analysis, and `.ds1`/`.dt1` editing. Use its MCP tools first, and
fall back to its CLI subcommands if MCP is not connected.

---

## MCP Tools Quick Reference

When the `capybara` MCP server is connected, prefer these tools grouped by
workflow:

### MPQ Archive & File Access

| Tool | Purpose |
|---|---|
| `mpq_info` | Show archive/profile metadata, loaded MPQ layers, and file counts. |
| `mpq_list` | List files in an MPQ archive or profile (supports substring/glob filtering). |
| `mpq_stat` | Check existence, size, compression, and source layer of a game path. |
| `mpq_read` | Read a file as `auto`, `text`, `base64`, or `hex` with `line_offset`/`max_lines` or `offset`/`length` slicing. |
| `mpq_extract` | Extract one or more files from an MPQ/profile to disk. |
| `mpq_grep` | Search across text files inside an MPQ or profile before reading individual files. |

### Game Data Tables & Strings

| Tool | Purpose |
|---|---|
| `txt_columns` | List column names for a Diablo II Excel `.txt` table (e.g. `skills.txt`, `monstats.txt`, `weapons.txt`). |
| `txt_query` | Query structured JSON rows from a `.txt` table with filters and column projection; automatically omits empty columns. |
| `tbl_lookup` | Look up string keys across `.tbl` tables in game priority order (`patchstring` -> `expansionstring` -> `string`). |
| `tbl_search` | Search `.tbl` string keys and values in game priority order (`patchstring` -> `expansionstring` -> `string`). |

### Binary & Sprite Inspection

| Tool | Purpose |
|---|---|
| `inspect_d2_file` | Parse and summarize D2 binary headers/structure (`.ds1`, `.dt1`, `.dc6`, `.dcc`, `.cof`, `.tbl`, palettes, etc.). |
| `inspect_sprite` | Inspect `.dc6`, `.dcc`, or `.cof` directions, frames, layers, bounding boxes, and dimensions. |
| `render_sprite` | Render a `.dc6`, `.dcc`, or `.cof` sprite frame/direction to PNG with an act or UI palette. |

### Diagnostics

| Tool | Purpose |
|---|---|
| `analyze_crash_log` | Parse a Diablo II crash log (`D2YYMMDD.txt` / `crash.log`) to identify the failing module, offset, and likely cause. |
| `check_compat` | Check mod/asset compatibility issues across profile layers and tables. |

### Map & Tile Editing (Requires `--profile <id>`)

Available when the MCP server is started with `--profile <id|path.toml>` (one
map open per session; all edits are undoable):

- **Browse & lifecycle**: `list_maps`, `open_map`, `new_map`, `map_info`, `check_map`, `render_map`, `save_map`
- **Terrain & cells**: `get_cells`, `paint`, `set_cell`, `copy_area`, `find_replace`, `reroll`, `resize_map`, `set_cell_flags`, `add_layer`, `clear`, `list_tiles`
- **Spawn control**: `regions`, `no_spawn_area`
- **Objects & NPCs**: `list_objects`, `list_placeable`, `add_object`, `edit_objects`
- **History**: `undo`, `redo`, `history`
- **Custom DT1 tiles**: `tile_template`, `create_tile`, `import_tile_image`, `reshape_tile`, `new_dt1`, `list_own_tiles`, `inspect_tile`

---

## CLI Fallback Quick Reference

Use `CapybarasD2Editor` on Linux or `CapybarasD2Editor.exe` on Windows when
the MCP server is not connected. Every CLI verb runs headless without opening
a window.

### MPQ Subcommands

Target either a standalone archive (`--mpq <file.mpq>`) or a full game profile
(`--profile <id|path.toml>`):

```bash
# Archive summary and file listing
CapybarasD2Editor mpq info --mpq patch_d2.mpq
CapybarasD2Editor mpq list --profile vanilla --filter excel

# File metadata, reading, and extraction
CapybarasD2Editor mpq stat data/global/excel/skills.txt --profile vanilla
CapybarasD2Editor mpq read data/global/excel/levels.txt --mpq patch_d2.mpq
CapybarasD2Editor mpq extract data/global/excel/monstats.txt --profile vanilla --out monstats.txt
```

### Profiles, Maps, and Rendering

```bash
# List auto-detected or configured profiles (writes default profiles on first run)
CapybarasD2Editor profiles list

# List maps in a profile
CapybarasD2Editor maps list --profile vanilla --filter town

# Render a DS1 map to PNG
CapybarasD2Editor render data/global/tiles/act1/town/towne1.ds1 --profile vanilla --zoom 1:2 --out towne1.png
```

---

## MCP Setup Snippets

Capybara serves MCP over stdio (JSON-RPC 2.0, one message per line). On
Windows, replace `CapybarasD2Editor` with `CapybarasD2Editor.exe` (or its
full path).

### Full Profile Mode (All Tools: MPQ, Data, Sprites, Diagnostics, Maps)

```json
{
  "mcpServers": {
    "capybara": {
      "command": "/path/to/CapybarasD2Editor",
      "args": ["mcp", "--profile", "vanilla"]
    }
  }
}
```

### Standalone MPQ Mode (No Game Profile Required)

Pin a default MPQ archive with `--mpq`:

```json
{
  "mcpServers": {
    "capybara-mpq": {
      "command": "/path/to/CapybarasD2Editor",
      "args": ["mcp", "--mpq", "/path/to/patch_d2.mpq"]
    }
  }
}
```

Or omit `--mpq` (`"args": ["mcp"]`) to start in ad-hoc standalone mode and
pass archive paths per tool call.

---

## Best Practices for AI Agents

1. **Query `.txt` tables with `txt_columns` + `txt_query`**, not raw
   `mpq_read`. Diablo II Excel tables often have 150-250+ tab-separated
   columns; `txt_query` returns compact JSON rows with empty columns omitted.
2. **Use `tbl_lookup` / `tbl_search` for game strings.** They automatically
   follow Diablo II's resolution order (`patchstring` -> `expansionstring` ->
   `string`), avoiding stale overrides from base archives.
3. **Search before reading.** Call `mpq_grep` or `mpq_list` with a filter
   before pulling full files into context.
4. **Slice large reads.** Always pass `line_offset` + `max_lines` (for text)
   or `offset` + `length` (for binary/hex) to `mpq_read` when inspecting large
   files.
5. **Respect read-only game folders.** Capybara never modifies the Diablo II
   install directory or existing `.mpq` files. All map and tile writes go to
   `capybara/saves/<profile>` (with `CHANGED.txt` and history snapshots). Set
   `CAPY_HOME` if the `capybara/` data directory lives outside the executable's
   folder.
6. **Verify visually when editing art or maps.** Call `render_map` or
   `render_sprite` and `check_map` after making changes so issues are caught
   before saving.
