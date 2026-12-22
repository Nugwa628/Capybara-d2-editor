//! Integration tests for the diagnostic MCP tools (`analyze_crash_log` and
//! `check_compat`). Self-contained: builds minimal valid D2 tables, DT1 and DS1
//! fixtures in a temp directory so all tests run without any private corpus.
#![allow(clippy::unwrap_used, clippy::panic, clippy::expect_used)]

use std::io::Cursor;
use std::path::Path;

use d2_assets::profile::LayerSpec;
use d2_assets::{GameVersion, Profile};
use d2_formats::ds1::{Cell, Ds1, Object};
use d2_formats::dt1::{Dt1, Tile};
use serde_json::{Value, json};

const CLEAN_MAP: &str = "data/global/tiles/act1/test/clean.ds1";
const BROKEN_MAP: &str = "data/global/tiles/act1/test/unlisted.ds1";

const LOG_START: &str = "---------------------------------------------------------------\r\n\
SE Realm startup at 2026-09-27 10:29:58.846\r\n\
---------------------------------------------------------------\r\n\
10:29:58.846  Diablo II running under Windows XP (Version 5.010)\r\n";

const LOG_ENTRY_MISSING: &str = "10:30:29.528  Error opening file: DATA\\LOCAL\\UI\\ENG\\EXPANSION\\G4.dc6\r\n\
10:30:29.528  ------------------------------------------------------\r\n\
10:30:29.529  PROGRAM:       Diablo II v1.13\r\n\
10:30:29.529  TIME:          2026-09-27 10:30:29.528\r\n\
10:30:29.529  ***** UNHANDLED EXCEPTION: ACCESS_VIOLATION (c0000005)\r\n\
10:30:29.529  Fault address:  027D1614 01:00010614 C:\\Program Files\\Diablo II\\ProjectD2\\D2CMP.dll\r\n\
10:30:29.546      Base:027C0000h  Size: 108000h  Name:D2CMP.dll        Path:C:\\Program Files\\Diablo II\\ProjectD2\\D2CMP.dll\r\n";

const LOG_AUTOMAP_HALT: &str = "10:34:37.671  PROGRAM:       Diablo II v1.13\r\n\
10:34:37.671  TIME:          2026-09-27 10:34:37.669\r\n\
10:34:37.671  --------  FILE:     LINE: 965  --------\r\n\
\r\n\
Halt\r\n\
Location : , line #965\r\n\
Expression : Unrecoverable internal error 6fb11827\r\n\
10:34:45.946  Enumerate modules...\r\n\
10:40:56.301      Base:6FAB0000h  Size:  E1000h  Name:D2Client.dll     Path:C:\\Program Files\\Diablo II\\ProjectD2\\D2Client.dll\r\n";

const LOG_PRESET_SIZE_AND_UNKNOWN: &str = "11:00:01.000  PROGRAM:       Diablo II v1.13\r\n\
11:00:01.000  TIME:          2026-09-27 11:00:01.000\r\n\
Halt\r\n\
Location : , line #2239\r\n\
Expression : Unrecoverable internal error 6fd5c664\r\n\
    Base:6FD50000h  Size:  A9000h  Name:D2COMMON.dll     Path:C:\\Diablo II\\D2COMMON.dll\r\n\
11:05:00.000  PROGRAM:       Diablo II v1.13\r\n\
11:05:00.000  TIME:          2026-09-27 11:05:00.000\r\n\
Halt\r\n\
Location : , line #646\r\n\
Expression : Unrecoverable internal error 6ff6339e\r\n\
    Base:6FF50000h  Size:  50000h  Name:Fog.dll          Path:C:\\Diablo II\\Fog.dll\r\n";

fn run(home: &Path, profile: &Profile, calls: &[Value]) -> Vec<Value> {
    let input: String = calls.iter().map(|c| format!("{c}\n")).collect();
    let mut out = Vec::new();
    capy_cli::mcp::serve(
        home.to_path_buf(),
        profile.clone(),
        &mut Cursor::new(input),
        &mut out,
    )
    .unwrap();
    String::from_utf8(out)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

fn call(id: u32, name: &str, args: Value) -> Value {
    json!({"jsonrpc":"2.0","id":id,"method":"tools/call","params":{"name":name,"arguments":args}})
}

fn text_of(r: &Value) -> String {
    r["result"]["content"][0]["text"]
        .as_str()
        .unwrap_or("")
        .to_owned()
}

fn json_ok(r: &Value) -> Value {
    assert!(
        r["result"]["isError"].is_null(),
        "expected success, got error: {}",
        text_of(r)
    );
    serde_json::from_str(&text_of(r)).unwrap()
}

fn assert_tool_err(r: &Value, needle: &str) {
    assert_eq!(
        r["result"]["isError"],
        true,
        "expected tool error, got: {}",
        text_of(r)
    );
    let t = text_of(r);
    assert!(
        t.to_lowercase().contains(&needle.to_lowercase()),
        "expected {needle:?} in {t:?}"
    );
}

fn write_rel(root: &Path, rel: &str, bytes: &[u8]) {
    let p = root.join(rel);
    if let Some(parent) = p.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(p, bytes).unwrap();
}

/// Builds a synthetic D2 data folder with LvlTypes/Levels/LvlPrest, a valid
/// DT1, a clean registered map, and a broken unregistered map.
fn build_fixture_profile(root: &Path) -> Profile {
    let data = root.join("game");

    let lvl_types = [
        "Name\tId\tFile 1\tFile 2\tAct",
        "None\t0\t0\t0\t1",
        "Act 1 - Test\t1\tact1/test/floor.dt1\t0\t1",
    ]
    .join("\r\n")
        + "\r\n";
    write_rel(
        &data,
        "data/global/excel/lvltypes.txt",
        lvl_types.as_bytes(),
    );

    let levels = [
        "Name\tId\tPal\tAct\tQuestFlag\tQuestFlagEx\tLayer\tSizeX\tSizeY\tSizeX(N)\tSizeY(N)\tSizeX(H)\tSizeY(H)\tOffsetX\tOffsetY\tDepend\tDrlgType\tLevelType\tWaypoint\tLevelName\tEntryFile",
        "None\t0\t0\t0\t\t\t0\t0\t0\t0\t0\t0\t0\t0\t0\t0\t1\t0\t255\tNone\tA1L1",
        "Rogue Encampment\t1\t0\t0\t\t\t1\t8\t8\t8\t8\t8\t8\t0\t0\t0\t2\t1\t255\tRogue Encampment\tA1L1",
        "Guild 4\t2\t0\t0\t\t\t2\t8\t8\t8\t8\t8\t8\t100\t100\t0\t2\t1\t255\tGuild 4\tG4",
    ]
    .join("\r\n")
        + "\r\n";
    write_rel(&data, "data/global/excel/levels.txt", levels.as_bytes());

    let lvl_prest = [
        "Name\tDef\tLevelId\tPopulate\tLogicals\tOutdoors\tAnimate\tKillEdge\tFillBlanks\tSizeX\tSizeY\tAutoMap\tScan\tPops\tPopPad\tFiles\tFile1\tFile2\tFile3\tFile4\tFile5\tFile6\tDt1Mask\tBeta\tExpansion",
        "Test Clean\t0\t1\t1\t1\t1\t1\t1\t1\t0\t0\t0\t1\t0\t0\t1\tact1/test/clean.ds1\t0\t0\t0\t0\t0\t1\t0\t",
    ]
    .join("\r\n")
        + "\r\n";
    write_rel(
        &data,
        "data/global/excel/lvlprest.txt",
        lvl_prest.as_bytes(),
    );

    // Entry loading-screen image referenced by Level 1 (A1L1.dc6).
    write_rel(&data, "data/local/ui/eng/expansion/a1l1.dc6", b"dummy");

    // Minimal valid DT1 containing floor (0, 1, 0) and blocking blank floor (0, 30, 0).
    let dt1 = Dt1 {
        version: (7, 6),
        tiles: vec![
            Tile {
                orientation: 0,
                main_index: 1,
                sub_index: 0,
                width: 160,
                height: -128,
                subtile_flags: [0; 25],
                ..Tile::default()
            },
            Tile {
                orientation: 0,
                main_index: 30,
                sub_index: 0,
                width: 160,
                height: -128,
                subtile_flags: [0x01; 25],
                ..Tile::default()
            },
        ],
    };
    write_rel(
        &data,
        "data/global/tiles/act1/test/floor.dt1",
        &dt1.to_bytes().unwrap(),
    );

    // Clean 9x9 DS1 (matches Levels.txt SizeX=8, SizeY=8 = DS1 size - 1).
    let mut clean = Ds1::new(9, 9, 0);
    let floor_cell = Cell(0xC2).with_indices(1, 0);
    for y in 0..9 {
        for x in 0..9 {
            clean.floors[0].set(x, y, floor_cell);
        }
    }
    // Special entry marker 10/30/0 on wall1 at (4, 4).
    clean.walls[0]
        .tiles
        .set(4, 4, Cell(0x81).with_indices(30, 0));
    clean.walls[0].orientations.set(4, 4, 10);
    clean.files = vec![b"c:\\d2\\data\\global\\tiles\\act1\\test\\floor.tg1".to_vec()];
    write_rel(&data, CLEAN_MAP, &clean.to_bytes().unwrap());

    // Broken DS1 not listed in LvlPrest, with an unknown tile and an out-of-bounds object.
    let mut broken = Ds1::new(9, 9, 0);
    broken.floors[0].set(1, 2, Cell(0xC2).with_indices(42, 7));
    broken.objects.push(Object {
        kind: 2,
        id: 1,
        x: 500,
        y: 500,
        flags: 0,
    });
    write_rel(&data, BROKEN_MAP, &broken.to_bytes().unwrap());

    Profile {
        id: "diag_test".into(),
        name: "diag_test".into(),
        game_version: GameVersion::V113c,
        layers: vec![LayerSpec::Saves, LayerSpec::Folder { path: data }],
    }
}

#[test]
fn tools_list_exposes_diag_tools() {
    let tmp = tempfile::tempdir().unwrap();
    let profile = Profile {
        id: "t".into(),
        name: "t".into(),
        game_version: GameVersion::V113c,
        layers: vec![LayerSpec::Saves],
    };
    let replies = run(
        tmp.path(),
        &profile,
        &[json!({"jsonrpc":"2.0","id":1,"method":"tools/list"})],
    );
    let tools = replies[0]["result"]["tools"].as_array().unwrap();
    let names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert!(names.contains(&"analyze_crash_log"), "{names:?}");
    assert!(names.contains(&"check_compat"), "{names:?}");
}

#[test]
fn analyze_crash_log_inline_text_and_levels_entry_lookup() {
    let tmp = tempfile::tempdir().unwrap();
    let profile = build_fixture_profile(tmp.path());
    let combined = format!("{LOG_START}{LOG_ENTRY_MISSING}{LOG_START}{LOG_AUTOMAP_HALT}");

    let replies = run(
        tmp.path(),
        &profile,
        &[
            call(1, "analyze_crash_log", json!({"text": combined})),
            call(2, "analyze_crash_log", json!({"text": "no crashes here"})),
        ],
    );

    let res = json_ok(&replies[0]);
    assert_eq!(res["source"], "text");
    assert_eq!(res["levels_loaded"], true);
    assert_eq!(res["crash_count"], 2);
    let crashes = res["crashes"].as_array().unwrap();
    assert_eq!(crashes.len(), 2);

    // Crash 1: ACCESS_VIOLATION on missing loading-screen EntryFile G4.dc6.
    let c0 = &crashes[0];
    assert_eq!(c0["time"], "2026-09-27 10:30:29");
    assert_eq!(c0["kind"], "exception");
    assert_eq!(c0["what"], "ACCESS_VIOLATION");
    assert_eq!(c0["module"], "D2CMP.dll");
    assert_eq!(c0["offset"], "0x11614");
    assert_eq!(c0["address"], "0x27d1614");
    assert_eq!(
        c0["failed_files"],
        json!(["DATA\\LOCAL\\UI\\ENG\\EXPANSION\\G4.dc6"])
    );
    assert_eq!(c0["explanation"]["cause"], "entry_image");
    assert_eq!(c0["explanation"]["known"], true);
    assert_eq!(c0["explanation"]["check_compat_recommended"], true);
    assert!(
        c0["explanation"]["detail"]
            .as_str()
            .unwrap()
            .contains("2 Guild 4"),
        "expected Levels.txt lookup in detail: {}",
        c0["explanation"]["detail"]
    );

    // Crash 2: Halt in D2Client automap range check.
    let c1 = &crashes[1];
    assert_eq!(c1["time"], "2026-09-27 10:34:37");
    assert_eq!(c1["kind"], "halt");
    assert_eq!(c1["line"], 965);
    assert_eq!(c1["module"], "D2Client.dll");
    assert_eq!(c1["address"], "0x6fb11827");
    assert_eq!(c1["offset"], "0x61827");
    assert_eq!(c1["explanation"]["cause"], "automap_range");
    assert_eq!(c1["explanation"]["known"], true);

    // Empty / non-crash text produces 0 crashes cleanly.
    let empty = json_ok(&replies[1]);
    assert_eq!(empty["crash_count"], 0);
    assert_eq!(empty["crashes"].as_array().unwrap().len(), 0);
}

#[test]
fn analyze_crash_log_from_file_and_error_cases() {
    let tmp = tempfile::tempdir().unwrap();
    let profile = Profile {
        id: "t".into(),
        name: "t".into(),
        game_version: GameVersion::V113c,
        layers: vec![LayerSpec::Saves],
    };

    let log_file = tmp.path().join("D2260927.txt");
    std::fs::write(&log_file, LOG_PRESET_SIZE_AND_UNKNOWN).unwrap();

    let huge_file = tmp.path().join("huge.txt");
    {
        let f = std::fs::File::create(&huge_file).unwrap();
        f.set_len((8 << 20) + 64).unwrap();
    }

    let missing_file = tmp.path().join("does_not_exist.txt");

    let replies = run(
        tmp.path(),
        &profile,
        &[
            call(
                1,
                "analyze_crash_log",
                json!({"path": log_file.to_str().unwrap()}),
            ),
            call(2, "analyze_crash_log", json!({})),
            call(
                3,
                "analyze_crash_log",
                json!({"path": log_file.to_str().unwrap(), "text": "inline"}),
            ),
            call(
                4,
                "analyze_crash_log",
                json!({"path": missing_file.to_str().unwrap()}),
            ),
            call(
                5,
                "analyze_crash_log",
                json!({"path": huge_file.to_str().unwrap()}),
            ),
            call(6, "analyze_crash_log", json!({"path": "   "})),
        ],
    );

    let res = json_ok(&replies[0]);
    assert_eq!(res["source"], "path");
    assert_eq!(res["path"], log_file.to_str().unwrap());
    assert_eq!(res["levels_loaded"], false);
    assert_eq!(res["crash_count"], 2);
    let crashes = res["crashes"].as_array().unwrap();
    assert_eq!(crashes[0]["explanation"]["cause"], "preset_size");
    assert_eq!(crashes[0]["explanation"]["known"], true);
    assert_eq!(crashes[0]["line"], 2239);
    assert_eq!(crashes[1]["explanation"]["cause"], "unknown");
    assert_eq!(crashes[1]["explanation"]["known"], false);
    assert_eq!(crashes[1]["module"], "Fog.dll");

    assert_tool_err(&replies[1], "either path or text");
    assert_tool_err(&replies[2], "not both");
    assert_tool_err(&replies[3], "cannot read");
    assert_tool_err(&replies[4], "too large");
    assert_tool_err(&replies[5], "non-empty");
}

#[test]
fn check_compat_open_map_clean_vs_broken_and_limit() {
    let tmp = tempfile::tempdir().unwrap();
    let profile = build_fixture_profile(tmp.path());

    let replies = run(
        tmp.path(),
        &profile,
        &[
            call(1, "open_map", json!({"path": CLEAN_MAP})),
            call(2, "check_compat", json!({})),
            // Introduce a missing tile and an out-of-bounds object in memory.
            call(
                3,
                "set_cell",
                json!({"layer": "floor1", "x": 2, "y": 3, "main": 42, "sub": 7}),
            ),
            call(
                4,
                "add_object",
                json!({"type": 2, "id": 1, "x": 999, "y": 999}),
            ),
            call(5, "check_compat", json!({})),
            call(6, "check_compat", json!({"limit": 1})),
        ],
    );

    assert!(replies[0]["result"]["isError"].is_null());

    // Clean map has zero errors.
    let clean = json_ok(&replies[1]);
    assert_eq!(clean["map"], "data\\global\\tiles\\act1\\test\\clean.ds1");
    assert_eq!(clean["summary"]["error"], 0, "clean findings: {clean}");
    assert_eq!(clean["truncated"], false);
    assert!(clean["total_findings"].as_u64().unwrap() > 0);
    let clean_findings = clean["findings"].as_array().unwrap();
    assert!(
        clean_findings.iter().any(|f| {
            f["severity"] == "ok" && f["message"].as_str().unwrap().contains("Every placed tile")
        }),
        "{clean_findings:?}"
    );

    assert!(replies[2]["result"]["isError"].is_null());
    assert!(replies[3]["result"]["isError"].is_null());

    // Broken in-memory map reports missing tile (with cell [2, 3] and fix) and out-of-bounds object.
    let broken = json_ok(&replies[4]);
    assert!(
        broken["summary"]["error"].as_u64().unwrap() >= 2,
        "broken findings: {broken}"
    );
    let findings = broken["findings"].as_array().unwrap();
    let tile_err = findings
        .iter()
        .find(|f| {
            f["severity"] == "error"
                && f["area"] == "tiles"
                && f["message"].as_str().unwrap().contains("no graphic")
        })
        .expect("missing tile finding");
    assert_eq!(tile_err["cells"], json!([[2, 3]]));
    assert!(
        tile_err["fixes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|fix| fix["auto_fixable"] == true),
        "{tile_err}"
    );

    let obj_err = findings
        .iter()
        .find(|f| {
            f["severity"] == "error"
                && f["area"] == "objects"
                && f["message"].as_str().unwrap().contains("outside the map")
        })
        .expect("out-of-bounds object finding");
    assert!(!obj_err["fixes"].as_array().unwrap().is_empty());

    // limit=1 truncates findings while keeping full summary and total_findings.
    let limited = json_ok(&replies[5]);
    assert_eq!(limited["findings"].as_array().unwrap().len(), 1);
    assert_eq!(limited["truncated"], true);
    assert_eq!(limited["total_findings"], broken["total_findings"]);
    assert_eq!(limited["summary"], broken["summary"]);
}

#[test]
fn check_compat_map_arg_preserves_open_map_and_handles_errors() {
    let tmp = tempfile::tempdir().unwrap();
    let profile = build_fixture_profile(tmp.path());

    let replies = run(
        tmp.path(),
        &profile,
        &[
            // No map open and no map arg -> error.
            call(1, "check_compat", json!({})),
            // Missing map arg -> error.
            call(
                2,
                "check_compat",
                json!({"map": "data/global/tiles/act1/test/nope.ds1"}),
            ),
            // Open clean map and dirty it.
            call(3, "open_map", json!({"path": CLEAN_MAP})),
            call(
                4,
                "set_cell",
                json!({"layer": "floor1", "x": 0, "y": 0, "hidden": true}),
            ),
            // Inspect BROKEN_MAP via map arg without clobbering CLEAN_MAP.
            call(5, "check_compat", json!({"map": BROKEN_MAP})),
            // Confirm CLEAN_MAP is still open and dirty.
            call(6, "map_info", json!({})),
        ],
    );

    assert_tool_err(&replies[0], "No map is open");
    assert_tool_err(&replies[1], "not found");
    assert!(replies[2]["result"]["isError"].is_null());
    assert!(replies[3]["result"]["isError"].is_null());

    let inspected = json_ok(&replies[4]);
    assert_eq!(
        inspected["map"],
        "data\\global\\tiles\\act1\\test\\unlisted.ds1"
    );
    let findings = inspected["findings"].as_array().unwrap();
    assert!(
        findings.iter().any(|f| {
            f["severity"] == "error"
                && f["message"]
                    .as_str()
                    .unwrap()
                    .contains("Not referenced by LvlPrest.txt")
        }),
        "{findings:?}"
    );
    assert!(
        findings.iter().any(|f| {
            f["severity"] == "error" && f["message"].as_str().unwrap().contains("outside the map")
        }),
        "{findings:?}"
    );

    let info = text_of(&replies[5]);
    assert!(
        info.contains("clean.ds1") && info.contains("unsaved changes"),
        "open map was clobbered: {info}"
    );
}
