//! Integration tests for MCP `txt_columns` and `txt_query` tools.
#![allow(clippy::unwrap_used, clippy::panic, clippy::expect_used)]

use std::io::Cursor;
use std::path::Path;

use d2_assets::mpq::hash_string;
use d2_assets::profile::LayerSpec;
use d2_assets::{GameVersion, Profile};
use serde_json::{Value, json};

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

fn ok_json(r: &Value) -> Value {
    assert!(
        r["result"]["isError"].is_null(),
        "expected success, got error: {}",
        text_of(r)
    );
    serde_json::from_str(&text_of(r)).unwrap()
}

fn assert_err(r: &Value, needle: &str) {
    assert_eq!(
        r["result"]["isError"],
        true,
        "expected error, got: {}",
        text_of(r)
    );
    let txt = text_of(r);
    assert!(
        txt.contains(needle),
        "expected {needle:?} in error message: {txt}"
    );
}

fn write_table(root: &Path, rel: &str, body: &str) {
    let p = root.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, body.as_bytes()).unwrap();
}

/// Minimal MPQ v1 writer for uncompressed stored files (for testing `mpq` param).
fn build_mpq(files: &[(&str, &[u8])]) -> Vec<u8> {
    const HEADER_SIZE: usize = 0x20;
    const FLAG_EXISTS: u32 = 0x8000_0000;

    fn crypt_table() -> [u32; 0x500] {
        let mut table = [0u32; 0x500];
        let mut seed: u32 = 0x0010_0001;
        for i in 0..0x100usize {
            let mut j = i;
            for _ in 0..5 {
                seed = (seed * 125 + 3) % 0x2AAAAB;
                let hi = (seed & 0xFFFF) << 16;
                seed = (seed * 125 + 3) % 0x2AAAAB;
                let lo = seed & 0xFFFF;
                table[j] = hi | lo;
                j += 0x100;
            }
        }
        table
    }

    fn encrypt(data: &mut [u8], mut key: u32) {
        let table = crypt_table();
        let mut seed2: u32 = 0xEEEE_EEEE;
        for chunk in data.as_chunks_mut::<4>().0 {
            seed2 = seed2.wrapping_add(table[0x400 + (key & 0xFF) as usize]);
            let plain = u32::from_le_bytes(*chunk);
            *chunk = (plain ^ key.wrapping_add(seed2)).to_le_bytes();
            key = ((!key) << 0x15).wrapping_add(0x1111_1111) | (key >> 0x0B);
            seed2 = plain
                .wrapping_add(seed2)
                .wrapping_add(seed2 << 5)
                .wrapping_add(3);
        }
    }

    let mut body = Vec::new();
    let mut blocks: Vec<(u32, u32, u32, u32)> = Vec::new();
    for &(_, data) in files {
        let pos = HEADER_SIZE + body.len();
        blocks.push((
            pos as u32,
            data.len() as u32,
            data.len() as u32,
            FLAG_EXISTS,
        ));
        body.extend_from_slice(data);
    }

    let n = (files.len() * 2).max(4).next_power_of_two();
    let mask = n - 1;
    let mut hashes = vec![
        (
            0xFFFF_FFFFu32,
            0xFFFF_FFFFu32,
            0xFFFFu16,
            0u16,
            0xFFFF_FFFFu32
        );
        n
    ];
    for (i, &(name, _)) in files.iter().enumerate() {
        let mut idx = hash_string(name, 0) as usize & mask;
        while hashes[idx].4 != 0xFFFF_FFFF {
            idx = (idx + 1) & mask;
        }
        hashes[idx] = (hash_string(name, 1), hash_string(name, 2), 0, 0, i as u32);
    }

    let mut hash_bytes = Vec::with_capacity(n * 16);
    for (a, b, locale, platform, block) in hashes {
        hash_bytes.extend_from_slice(&a.to_le_bytes());
        hash_bytes.extend_from_slice(&b.to_le_bytes());
        hash_bytes.extend_from_slice(&locale.to_le_bytes());
        hash_bytes.extend_from_slice(&platform.to_le_bytes());
        hash_bytes.extend_from_slice(&block.to_le_bytes());
    }
    encrypt(&mut hash_bytes, hash_string("(hash table)", 3));

    let mut block_bytes = Vec::with_capacity(blocks.len() * 16);
    for (pos, csize, fsize, flags) in &blocks {
        block_bytes.extend_from_slice(&pos.to_le_bytes());
        block_bytes.extend_from_slice(&csize.to_le_bytes());
        block_bytes.extend_from_slice(&fsize.to_le_bytes());
        block_bytes.extend_from_slice(&flags.to_le_bytes());
    }
    encrypt(&mut block_bytes, hash_string("(block table)", 3));

    let hash_pos = HEADER_SIZE + body.len();
    let block_pos = hash_pos + hash_bytes.len();
    let archive_size = block_pos + block_bytes.len();

    let mut out = Vec::with_capacity(archive_size);
    out.extend_from_slice(b"MPQ\x1a");
    out.extend_from_slice(&(HEADER_SIZE as u32).to_le_bytes());
    out.extend_from_slice(&(archive_size as u32).to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes()); // format_version v1
    out.extend_from_slice(&3u16.to_le_bytes()); // 4096-byte sectors
    out.extend_from_slice(&(hash_pos as u32).to_le_bytes());
    out.extend_from_slice(&(block_pos as u32).to_le_bytes());
    out.extend_from_slice(&(n as u32).to_le_bytes());
    out.extend_from_slice(&(blocks.len() as u32).to_le_bytes());
    out.extend_from_slice(&body);
    out.extend_from_slice(&hash_bytes);
    out.extend_from_slice(&block_bytes);
    out
}

const SKILLS_TXT: &str = "\
skill\tId\tcharclass\treqlevel\tElement\tNotes\r\n\
Attack\t0\t\t1\t\tbasic\r\n\
Fire Bolt\t1\tsor\t1\tfire\tstarter\r\n\
Warmth\t2\tsor\t1\t\tpassive\r\n\
\r\n\
Fire Ball\t10\tsor\t12\tfire\taoe\r\n\
Ice Bolt\t11\tsor\t1\tcold\t\r\n\
Fire Claws\t12\tdru\t18\tfire\tmelee\r\n\
Bash\t20\tbar\t1\t\tknockback\r\n";

fn setup_profile(tmp: &Path) -> (Profile, std::path::PathBuf) {
    let data = tmp.join("game_data");
    write_table(&data, "Data/Global/Excel/Skills.txt", SKILLS_TXT);
    let profile = Profile {
        id: "test".into(),
        name: "test".into(),
        game_version: GameVersion::V113c,
        layers: vec![LayerSpec::Saves, LayerSpec::Folder { path: data.clone() }],
    };
    (profile, data)
}

#[test]
fn tools_list_advertises_txt_tools() {
    let tmp = tempfile::tempdir().unwrap();
    let (profile, _) = setup_profile(tmp.path());
    let replies = run(
        tmp.path(),
        &profile,
        &[json!({"jsonrpc":"2.0","id":1,"method":"tools/list"})],
    );
    let tools = replies[0]["result"]["tools"].as_array().unwrap();
    let cols = tools.iter().find(|t| t["name"] == "txt_columns").unwrap();
    let query = tools.iter().find(|t| t["name"] == "txt_query").unwrap();

    assert_eq!(cols["inputSchema"]["required"], json!(["table"]));
    assert!(cols["inputSchema"]["properties"]["mpq"].is_object());

    assert_eq!(query["inputSchema"]["required"], json!(["table"]));
    for prop in [
        "table",
        "mpq",
        "filter",
        "column_filters",
        "exact",
        "columns",
        "include_empty",
        "offset",
        "limit",
    ] {
        assert!(
            query["inputSchema"]["properties"][prop].is_object(),
            "missing schema property {prop}"
        );
    }
}

#[test]
fn txt_columns_resolves_short_and_full_paths_and_overlay_priority() {
    let tmp = tempfile::tempdir().unwrap();
    let (profile, data) = setup_profile(tmp.path());

    let replies = run(
        tmp.path(),
        &profile,
        &[
            call(1, "txt_columns", json!({"table": "skills"})),
            call(2, "txt_columns", json!({"table": "Skills.TXT"})),
            call(
                3,
                "txt_columns",
                json!({"table": "data/global/excel/skills.txt"}),
            ),
            call(
                4,
                "txt_columns",
                json!({"table": "DATA\\GLOBAL\\EXCEL\\SKILLS.TXT"}),
            ),
        ],
    );

    let expected_source = data.display().to_string();
    for reply in &replies {
        let j = ok_json(reply);
        assert_eq!(j["table"], "data\\global\\excel\\skills.txt");
        assert_eq!(j["source"], expected_source);
        assert_eq!(j["rows"], 8);
        assert_eq!(
            j["columns"],
            json!(["skill", "Id", "charclass", "reqlevel", "Element", "Notes"])
        );
    }

    // Saves layer overrides base folder layer.
    let saves = tmp.path().join("saves").join("test");
    write_table(
        &saves,
        "data/global/excel/skills.txt",
        "skill\tId\tCustomCol\nOverride\t99\tyes\n",
    );
    let replies = run(
        tmp.path(),
        &profile,
        &[call(1, "txt_columns", json!({"table": "skills"}))],
    );
    let j = ok_json(&replies[0]);
    assert_eq!(j["table"], "data\\global\\excel\\skills.txt");
    assert_eq!(j["source"], "saves\\test");
    assert_eq!(j["rows"], 1);
    assert_eq!(j["columns"], json!(["skill", "Id", "CustomCol"]));
}

#[test]
fn txt_query_filtering_projection_and_include_empty() {
    let tmp = tempfile::tempdir().unwrap();
    let (profile, _) = setup_profile(tmp.path());

    let replies = run(
        tmp.path(),
        &profile,
        &[
            // 1. Global case-insensitive filter across any cell
            call(1, "txt_query", json!({"table": "skills", "filter": "FIRE"})),
            // 2. column_filters (default substring) + case-insensitive column names
            call(
                2,
                "txt_query",
                json!({
                    "table": "skills",
                    "column_filters": {"CHARCLASS": "sor", "skill": "bolt"}
                }),
            ),
            // 3. column_filters substring vs exact on "Id": "1"
            call(
                3,
                "txt_query",
                json!({"table": "skills", "column_filters": {"id": "1"}}),
            ),
            call(
                4,
                "txt_query",
                json!({"table": "skills", "column_filters": {"id": "1"}, "exact": true}),
            ),
            // 4. exact: true matches empty cells cleanly
            call(
                5,
                "txt_query",
                json!({
                    "table": "skills",
                    "column_filters": {"charclass": "", "skill": "Attack"},
                    "exact": true
                }),
            ),
            // 5. columns projection with include_empty: false (default) vs true
            call(
                6,
                "txt_query",
                json!({
                    "table": "skills",
                    "column_filters": {"skill": "Ice Bolt"},
                    "columns": ["skill", "Element", "Notes"]
                }),
            ),
            call(
                7,
                "txt_query",
                json!({
                    "table": "skills",
                    "column_filters": {"skill": "Ice Bolt"},
                    "columns": ["skill", "Element", "Notes"],
                    "include_empty": true
                }),
            ),
            // 6. include_empty false vs true without column projection on row with blanks
            call(
                8,
                "txt_query",
                json!({
                    "table": "skills",
                    "column_filters": {"skill": "Attack"},
                    "exact": true
                }),
            ),
            call(
                9,
                "txt_query",
                json!({
                    "table": "skills",
                    "column_filters": {"skill": "Attack"},
                    "exact": true,
                    "include_empty": true
                }),
            ),
        ],
    );

    // 1. Global filter "FIRE" matches Fire Bolt (_row 1), Fire Ball (_row 4), Fire Claws (_row 6)
    let j1 = ok_json(&replies[0]);
    assert_eq!(j1["total_rows"], 8);
    assert_eq!(j1["matched_rows"], 3);
    assert_eq!(j1["truncated"], false);
    let rows1 = j1["rows"].as_array().unwrap();
    assert_eq!(rows1.len(), 3);
    assert_eq!(rows1[0]["_row"], 1);
    assert_eq!(rows1[0]["skill"], "Fire Bolt");
    assert_eq!(rows1[1]["_row"], 4); // row 3 is an interior blank row
    assert_eq!(rows1[1]["skill"], "Fire Ball");
    assert_eq!(rows1[2]["_row"], 6);
    assert_eq!(rows1[2]["skill"], "Fire Claws");

    // 2. column_filters ANDed: sor + bolt -> Fire Bolt & Ice Bolt
    let j2 = ok_json(&replies[1]);
    assert_eq!(j2["matched_rows"], 2);
    let names2: Vec<&str> = j2["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["skill"].as_str().unwrap())
        .collect();
    assert_eq!(names2, vec!["Fire Bolt", "Ice Bolt"]);

    // 3. substring id="1" matches 1, 10, 11, 12; exact id="1" matches only 1
    let j3 = ok_json(&replies[2]);
    assert_eq!(j3["matched_rows"], 4);
    let j4 = ok_json(&replies[3]);
    assert_eq!(j4["matched_rows"], 1);
    assert_eq!(j4["rows"][0]["skill"], "Fire Bolt");
    assert_eq!(j4["rows"][0]["Id"], "1");

    // 4. exact match on empty charclass + Attack
    let j5 = ok_json(&replies[4]);
    assert_eq!(j5["matched_rows"], 1);
    assert_eq!(j5["rows"][0]["_row"], 0);
    assert_eq!(j5["rows"][0]["skill"], "Attack");

    // 5. columns projection: Notes is empty on Ice Bolt
    let j6 = ok_json(&replies[5]);
    assert_eq!(
        j6["rows"][0],
        json!({"_row": 5, "skill": "Ice Bolt", "Element": "cold"})
    );
    let j7 = ok_json(&replies[6]);
    assert_eq!(
        j7["rows"][0],
        json!({"_row": 5, "skill": "Ice Bolt", "Element": "cold", "Notes": ""})
    );

    // 6. full row include_empty false vs true on Attack (charclass & Element are empty)
    let j8 = ok_json(&replies[7]);
    assert_eq!(
        j8["rows"][0],
        json!({"_row": 0, "skill": "Attack", "Id": "0", "reqlevel": "1", "Notes": "basic"})
    );
    let j9 = ok_json(&replies[8]);
    assert_eq!(
        j9["rows"][0],
        json!({
            "_row": 0,
            "skill": "Attack",
            "Id": "0",
            "charclass": "",
            "reqlevel": "1",
            "Element": "",
            "Notes": "basic"
        })
    );
}

#[test]
fn txt_query_pagination_and_bounds() {
    let tmp = tempfile::tempdir().unwrap();
    let (profile, _) = setup_profile(tmp.path());

    // sor has 4 rows: _row 1 (Fire Bolt), 2 (Warmth), 4 (Fire Ball), 5 (Ice Bolt)
    let replies = run(
        tmp.path(),
        &profile,
        &[
            call(
                1,
                "txt_query",
                json!({
                    "table": "skills",
                    "column_filters": {"charclass": "sor"},
                    "columns": ["skill"],
                    "offset": 0,
                    "limit": 2
                }),
            ),
            call(
                2,
                "txt_query",
                json!({
                    "table": "skills",
                    "column_filters": {"charclass": "sor"},
                    "columns": ["skill"],
                    "offset": 2,
                    "limit": 2
                }),
            ),
            call(
                3,
                "txt_query",
                json!({
                    "table": "skills",
                    "column_filters": {"charclass": "sor"},
                    "columns": ["skill"],
                    "offset": 10,
                    "limit": 2
                }),
            ),
            call(4, "txt_query", json!({"table": "skills", "limit": 0})),
            call(5, "txt_query", json!({"table": "skills", "limit": 501})),
            call(6, "txt_query", json!({"table": "skills", "offset": -1})),
        ],
    );

    let p1 = ok_json(&replies[0]);
    assert_eq!(p1["total_rows"], 8);
    assert_eq!(p1["matched_rows"], 4);
    assert_eq!(p1["offset"], 0);
    assert_eq!(p1["limit"], 2);
    assert_eq!(p1["truncated"], true);
    assert_eq!(
        p1["rows"],
        json!([
            {"_row": 1, "skill": "Fire Bolt"},
            {"_row": 2, "skill": "Warmth"}
        ])
    );

    let p2 = ok_json(&replies[1]);
    assert_eq!(p2["matched_rows"], 4);
    assert_eq!(p2["offset"], 2);
    assert_eq!(p2["limit"], 2);
    assert_eq!(p2["truncated"], false);
    assert_eq!(
        p2["rows"],
        json!([
            {"_row": 4, "skill": "Fire Ball"},
            {"_row": 5, "skill": "Ice Bolt"}
        ])
    );

    let p3 = ok_json(&replies[2]);
    assert_eq!(p3["matched_rows"], 4);
    assert_eq!(p3["truncated"], false);
    assert_eq!(p3["rows"], json!([]));

    assert_err(&replies[3], "limit must be a whole number from 1 to 500");
    assert_err(&replies[4], "limit must be a whole number from 1 to 500");
    assert_err(&replies[5], "offset must be a whole number");
}

#[test]
fn txt_errors_for_invalid_columns_and_missing_tables() {
    let tmp = tempfile::tempdir().unwrap();
    let (profile, _) = setup_profile(tmp.path());

    let replies = run(
        tmp.path(),
        &profile,
        &[
            call(
                1,
                "txt_query",
                json!({"table": "skills", "column_filters": {"charclas": "sor"}}),
            ),
            call(
                2,
                "txt_query",
                json!({"table": "skills", "columns": ["zzzz_nonexistent"]}),
            ),
            call(3, "txt_columns", json!({"table": "does_not_exist"})),
            call(4, "txt_columns", json!({})),
            call(5, "txt_query", json!({"table": "skills", "exact": "yes"})),
        ],
    );

    assert_err(&replies[0], "Unknown column \"charclas\"");
    assert_err(&replies[0], "charclass");
    assert_err(&replies[1], "Unknown column \"zzzz_nonexistent\"");
    assert_err(&replies[1], "Available columns");
    assert_err(&replies[2], "not found");
    assert_err(&replies[3], "table is required");
    assert_err(&replies[4], "exact must be a boolean");
}

#[test]
fn txt_reads_from_standalone_mpq_archive() {
    let tmp = tempfile::tempdir().unwrap();
    let (profile, _) = setup_profile(tmp.path());

    let weapons_txt = b"name\tcode\ttype\tmin\tmax\r\nHand Axe\thax\taxe\t3\t6\r\nShort Sword\tssd\tswor\t2\t7\r\n";
    let mpq_bytes = build_mpq(&[("Data\\Global\\Excel\\Weapons.txt", weapons_txt)]);
    let mpq_path = tmp.path().join("custom.mpq");
    std::fs::write(&mpq_path, mpq_bytes).unwrap();
    let mpq_str = mpq_path.to_string_lossy().into_owned();

    let replies = run(
        tmp.path(),
        &profile,
        &[
            call(
                1,
                "txt_columns",
                json!({"table": "weapons", "mpq": mpq_str}),
            ),
            call(
                2,
                "txt_query",
                json!({
                    "table": "data/global/excel/weapons.txt",
                    "mpq": mpq_str,
                    "column_filters": {"type": "swor"}
                }),
            ),
            call(3, "txt_columns", json!({"table": "skills", "mpq": mpq_str})),
            call(
                4,
                "txt_columns",
                json!({"table": "weapons", "mpq": tmp.path().join("missing.mpq").to_string_lossy()}),
            ),
        ],
    );

    let c = ok_json(&replies[0]);
    assert_eq!(c["table"], "data\\global\\excel\\weapons.txt");
    assert_eq!(c["source"], mpq_str);
    assert_eq!(c["rows"], 2);
    assert_eq!(c["columns"], json!(["name", "code", "type", "min", "max"]));

    let q = ok_json(&replies[1]);
    assert_eq!(q["table"], "data\\global\\excel\\weapons.txt");
    assert_eq!(q["source"], mpq_str);
    assert_eq!(q["total_rows"], 2);
    assert_eq!(q["matched_rows"], 1);
    assert_eq!(
        q["rows"][0],
        json!({"_row": 1, "name": "Short Sword", "code": "ssd", "type": "swor", "min": "2", "max": "7"})
    );

    // skills.txt exists in overlay, but mpq was explicitly specified and doesn't have it.
    assert_err(&replies[2], "not found in MPQ");
    assert_err(&replies[3], "opening MPQ");
}

#[test]
fn txt_reads_direct_disk_file_fallback() {
    let tmp = tempfile::tempdir().unwrap();
    let (profile, _) = setup_profile(tmp.path());

    let loose = tmp.path().join("loose_table.txt");
    std::fs::write(&loose, "Key\tVal\nAlpha\t100\nBeta\t200\n").unwrap();
    let loose_str = loose.to_string_lossy().into_owned();

    let replies = run(
        tmp.path(),
        &profile,
        &[
            call(1, "txt_columns", json!({"table": loose_str})),
            call(
                2,
                "txt_query",
                json!({"table": loose_str, "filter": "beta"}),
            ),
        ],
    );

    let c = ok_json(&replies[0]);
    assert_eq!(c["table"], loose_str);
    assert_eq!(c["source"], loose_str);
    assert_eq!(c["rows"], 2);
    assert_eq!(c["columns"], json!(["Key", "Val"]));

    let q = ok_json(&replies[1]);
    assert_eq!(q["matched_rows"], 1);
    assert_eq!(
        q["rows"][0],
        json!({"_row": 1, "Key": "Beta", "Val": "200"})
    );
}
