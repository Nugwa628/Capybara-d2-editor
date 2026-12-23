//! Integration tests for the `mpq_grep` MCP tool.
#![allow(clippy::unwrap_used, clippy::panic, clippy::expect_used)]

use std::io::Cursor;
use std::path::{Path, PathBuf};

use d2_assets::mpq::hash_string;
use d2_assets::profile::LayerSpec;
use d2_assets::{GamePath, GameVersion, Profile};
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

fn grep_json(r: &Value) -> Value {
    assert!(
        r["result"]["isError"].is_null(),
        "unexpected error: {}",
        text_of(r)
    );
    serde_json::from_str(&text_of(r)).unwrap()
}

fn write_asset(root: &Path, rel: &str, bytes: &[u8]) {
    let dest = GamePath::new(rel).to_native(root);
    std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
    std::fs::write(dest, bytes).unwrap();
}

fn folder_profile(data_dir: &Path) -> Profile {
    Profile {
        id: "grep-test".into(),
        name: "grep-test".into(),
        game_version: GameVersion::V113c,
        layers: vec![
            LayerSpec::Saves,
            LayerSpec::Folder {
                path: data_dir.to_path_buf(),
            },
        ],
    }
}

/// Minimal uncompressed MPQ v1 builder for testing standalone `.mpq` grep.
fn build_mpq_v1(files: &[(&str, &[u8])]) -> Vec<u8> {
    const FLAG_EXISTS: u32 = 0x8000_0000;
    const HEADER_SIZE: usize = 0x20;

    fn crypt_table() -> [u32; 0x500] {
        let mut table = [0u32; 0x500];
        let mut seed: u32 = 0x0010_0001;
        for index1 in 0..0x100usize {
            let mut index2 = index1;
            for _ in 0..5 {
                seed = (seed.wrapping_mul(125).wrapping_add(3)) % 0x002A_AAAB;
                let temp1 = (seed & 0xFFFF) << 16;
                seed = (seed.wrapping_mul(125).wrapping_add(3)) % 0x002A_AAAB;
                let temp2 = seed & 0xFFFF;
                table[index2] = temp1 | temp2;
                index2 += 0x100;
            }
        }
        table
    }

    fn encrypt_bytes(data: &mut [u8], mut key: u32) {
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
    let mut blocks = Vec::with_capacity(files.len());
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

    let hash_entries = (files.len() * 2).max(4).next_power_of_two();
    let mask = hash_entries - 1;
    let mut hashes = vec![
        (
            0xFFFF_FFFFu32,
            0xFFFF_FFFFu32,
            0xFFFFu16,
            0u16,
            0xFFFF_FFFFu32
        );
        hash_entries
    ];
    for (i, &(name, _)) in files.iter().enumerate() {
        let mut idx = hash_string(name, 0) as usize & mask;
        while hashes[idx].4 != 0xFFFF_FFFF {
            idx = (idx + 1) & mask;
        }
        hashes[idx] = (hash_string(name, 1), hash_string(name, 2), 0, 0, i as u32);
    }

    let mut hash_bytes = Vec::with_capacity(hash_entries * 16);
    for (a, b, locale, platform, block) in &hashes {
        hash_bytes.extend_from_slice(&a.to_le_bytes());
        hash_bytes.extend_from_slice(&b.to_le_bytes());
        hash_bytes.extend_from_slice(&locale.to_le_bytes());
        hash_bytes.extend_from_slice(&platform.to_le_bytes());
        hash_bytes.extend_from_slice(&block.to_le_bytes());
    }
    encrypt_bytes(&mut hash_bytes, hash_string("(hash table)", 3));

    let mut block_bytes = Vec::with_capacity(blocks.len() * 16);
    for (pos, csize, fsize, flags) in &blocks {
        block_bytes.extend_from_slice(&pos.to_le_bytes());
        block_bytes.extend_from_slice(&csize.to_le_bytes());
        block_bytes.extend_from_slice(&fsize.to_le_bytes());
        block_bytes.extend_from_slice(&flags.to_le_bytes());
    }
    encrypt_bytes(&mut block_bytes, hash_string("(block table)", 3));

    let hash_pos = HEADER_SIZE + body.len();
    let block_pos = hash_pos + hash_bytes.len();
    let archive_size = block_pos + block_bytes.len();

    let mut out = Vec::with_capacity(archive_size);
    out.extend_from_slice(b"MPQ\x1a");
    out.extend_from_slice(&(HEADER_SIZE as u32).to_le_bytes());
    out.extend_from_slice(&(archive_size as u32).to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes()); // format_version v1
    out.extend_from_slice(&3u16.to_le_bytes()); // sector_shift (4096)
    out.extend_from_slice(&(hash_pos as u32).to_le_bytes());
    out.extend_from_slice(&(block_pos as u32).to_le_bytes());
    out.extend_from_slice(&(hash_entries as u32).to_le_bytes());
    out.extend_from_slice(&(blocks.len() as u32).to_le_bytes());
    out.extend_from_slice(&body);
    out.extend_from_slice(&hash_bytes);
    out.extend_from_slice(&block_bytes);
    out
}

fn write_mpq(dir: &Path, filename: &str, files: &[(&str, &[u8])]) -> PathBuf {
    let path = dir.join(filename);
    std::fs::write(&path, build_mpq_v1(files)).unwrap();
    path
}

#[test]
fn tools_list_advertises_mpq_grep() {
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
    let tool = tools
        .iter()
        .find(|t| t["name"] == "mpq_grep")
        .expect("mpq_grep listed in tools/list");
    let required = tool["inputSchema"]["required"].as_array().unwrap();
    assert_eq!(required, &[json!("pattern")]);
    let props = tool["inputSchema"]["properties"].as_object().unwrap();
    for key in [
        "pattern",
        "mpq",
        "path_filter",
        "extensions",
        "case_sensitive",
        "max_matches",
        "max_files",
        "context_chars",
    ] {
        assert!(props.contains_key(key), "missing property {key}");
    }
}

#[test]
fn overlay_grep_case_insensitive_and_case_sensitive() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("data_layer");
    write_asset(
        &data,
        "data/global/excel/skills.txt",
        b"skill\tId\tdesc\r\nFireBall\t47\tLaunches a FIREBALL\r\nIceBolt\t39\tCold bolt\r\n",
    );
    write_asset(
        &data,
        "data/global/excel/missiles.txt",
        b"Missile\tId\r\nfireball\t12\r\n",
    );
    // Non-text extension should be skipped by default.
    write_asset(&data, "data/global/sfx/fireball.wav", b"fireball audio");

    let profile = folder_profile(&data);
    let replies = run(
        tmp.path(),
        &profile,
        &[
            call(1, "mpq_grep", json!({"pattern": "fireball"})),
            call(
                2,
                "mpq_grep",
                json!({"pattern": "FireBall", "case_sensitive": true}),
            ),
        ],
    );

    let ci = grep_json(&replies[0]);
    assert_eq!(ci["pattern"], "fireball");
    assert_eq!(ci["files_scanned"], 2);
    assert_eq!(ci["files_matched"], 2);
    assert_eq!(ci["total_matches"], 3);
    assert_eq!(ci["truncated"], false);
    let matches = ci["matches"].as_array().unwrap();
    assert_eq!(matches.len(), 3);
    assert_eq!(matches[0]["file"], "data\\global\\excel\\missiles.txt");
    assert_eq!(matches[0]["line"], 2);
    assert_eq!(matches[0]["column"], 1);
    assert_eq!(matches[0]["row_label"], "fireball");
    assert_eq!(matches[1]["file"], "data\\global\\excel\\skills.txt");
    assert_eq!(matches[1]["line"], 2);
    assert_eq!(matches[1]["column"], 1);
    assert_eq!(matches[1]["row_label"], "FireBall");
    assert_eq!(matches[2]["file"], "data\\global\\excel\\skills.txt");
    assert_eq!(matches[2]["line"], 2);
    assert_eq!(matches[2]["column"], 24);

    let cs = grep_json(&replies[1]);
    assert_eq!(cs["files_scanned"], 2);
    assert_eq!(cs["files_matched"], 1);
    assert_eq!(cs["total_matches"], 1);
    assert_eq!(cs["matches"][0]["file"], "data\\global\\excel\\skills.txt");
    assert_eq!(cs["matches"][0]["column"], 1);
}

#[test]
fn path_filter_normalizes_separators_and_supports_custom_extensions() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("data_layer");
    write_asset(
        &data,
        "data/global/excel/skills.txt",
        b"skill\tname\nNova\tLightning\n",
    );
    write_asset(&data, "data/local/mod.ini", b"[mod]\nskill=Nova\n");
    write_asset(&data, "data/local/custom.xml", b"<spell>Nova</spell>\n");

    let profile = folder_profile(&data);
    let replies = run(
        tmp.path(),
        &profile,
        &[
            call(
                1,
                "mpq_grep",
                json!({"pattern": "Nova", "path_filter": "excel/"}),
            ),
            call(
                2,
                "mpq_grep",
                json!({"pattern": "Nova", "path_filter": "EXCEL\\"}),
            ),
            call(
                3,
                "mpq_grep",
                json!({"pattern": "Nova", "path_filter": "local/custom.xml"}),
            ),
            call(4, "mpq_grep", json!({"pattern": "Nova", "extensions": []})),
        ],
    );

    let forward = grep_json(&replies[0]);
    let backward = grep_json(&replies[1]);
    assert_eq!(forward, backward);
    assert_eq!(forward["files_scanned"], 1);
    assert_eq!(forward["total_matches"], 1);
    assert_eq!(
        forward["matches"][0]["file"],
        "data\\global\\excel\\skills.txt"
    );

    let explicit_xml = grep_json(&replies[2]);
    assert_eq!(explicit_xml["files_scanned"], 1);
    assert_eq!(explicit_xml["total_matches"], 1);
    assert_eq!(
        explicit_xml["matches"][0]["file"],
        "data\\local\\custom.xml"
    );

    let all_exts = grep_json(&replies[3]);
    assert_eq!(all_exts["files_scanned"], 3);
    assert_eq!(all_exts["total_matches"], 3);
}

#[test]
fn binary_files_with_nul_bytes_are_skipped() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("data_layer");
    write_asset(
        &data,
        "data/global/excel/valid.txt",
        b"Name\tVal\nMeteor\t100\n",
    );
    write_asset(
        &data,
        "data/global/excel/binary.txt",
        b"Header\x00Meteor\x00binary_payload",
    );

    let profile = folder_profile(&data);
    let replies = run(
        tmp.path(),
        &profile,
        &[call(1, "mpq_grep", json!({"pattern": "Meteor"}))],
    );

    let res = grep_json(&replies[0]);
    assert_eq!(res["files_scanned"], 1);
    assert_eq!(res["files_matched"], 1);
    assert_eq!(res["total_matches"], 1);
    assert_eq!(res["matches"][0]["file"], "data\\global\\excel\\valid.txt");
}

#[test]
fn wide_tsv_line_clips_snippet_and_sets_row_label() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("data_layer");
    let left_cols = (0..30)
        .map(|i| format!("col{i:02}"))
        .collect::<Vec<_>>()
        .join("\t");
    let right_cols = (30..60)
        .map(|i| format!("col{i:02}"))
        .collect::<Vec<_>>()
        .join("\t");
    let tsv = format!("Blizzard\t{left_cols}\tUNIQUE_TOKEN\t{right_cols}\n");
    write_asset(&data, "data/global/excel/skills.txt", tsv.as_bytes());
    write_asset(&data, "data/local/plain.ini", b"key=UNIQUE_TOKEN\n");

    let profile = folder_profile(&data);
    let replies = run(
        tmp.path(),
        &profile,
        &[call(
            1,
            "mpq_grep",
            json!({"pattern": "UNIQUE_TOKEN", "context_chars": 50}),
        )],
    );

    let res = grep_json(&replies[0]);
    assert_eq!(res["total_matches"], 2);
    let matches = res["matches"].as_array().unwrap();

    let tsv_hit = matches
        .iter()
        .find(|m| m["file"] == "data\\global\\excel\\skills.txt")
        .unwrap();
    assert_eq!(tsv_hit["row_label"], "Blizzard");
    let snippet = tsv_hit["snippet"].as_str().unwrap();
    assert!(
        snippet.starts_with("..."),
        "expected leading ellipsis: {snippet}"
    );
    assert!(
        snippet.ends_with("..."),
        "expected trailing ellipsis: {snippet}"
    );
    assert!(
        snippet.contains("UNIQUE_TOKEN"),
        "snippet missing match: {snippet}"
    );
    assert!(
        snippet.chars().count() <= 56,
        "snippet should stay bounded near context_chars + ellipses: {snippet}"
    );

    let plain_hit = matches
        .iter()
        .find(|m| m["file"] == "data\\local\\plain.ini")
        .unwrap();
    assert!(plain_hit.get("row_label").is_none());
    assert_eq!(plain_hit["snippet"], "key=UNIQUE_TOKEN");
}

#[test]
fn max_matches_and_max_files_truncate_cleanly() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("data_layer");
    write_asset(&data, "data/a.txt", b"hit one\nhit two\nhit three\n");
    write_asset(&data, "data/b.txt", b"hit four\nhit five\n");
    write_asset(&data, "data/c.txt", b"no match here\n");

    let profile = folder_profile(&data);
    let replies = run(
        tmp.path(),
        &profile,
        &[
            call(1, "mpq_grep", json!({"pattern": "hit", "max_matches": 3})),
            call(2, "mpq_grep", json!({"pattern": "hit", "max_matches": 5})),
            call(3, "mpq_grep", json!({"pattern": "hit", "max_files": 1})),
        ],
    );

    let capped = grep_json(&replies[0]);
    assert_eq!(capped["total_matches"], 3);
    assert_eq!(capped["matches"].as_array().unwrap().len(), 3);
    assert_eq!(capped["truncated"], true);

    let exact = grep_json(&replies[1]);
    assert_eq!(exact["total_matches"], 5);
    assert_eq!(exact["truncated"], false);

    let file_capped = grep_json(&replies[2]);
    assert_eq!(file_capped["files_scanned"], 1);
    assert_eq!(file_capped["truncated"], true);
}

#[test]
fn standalone_mpq_grep_and_missing_listfile_error() {
    let tmp = tempfile::tempdir().unwrap();
    let mpq_with_listfile = write_mpq(
        tmp.path(),
        "mod.mpq",
        &[
            (
                "(listfile)",
                b"data\\global\\excel\\skills.txt\r\ndata\\global\\excel\\weapons.txt\r\ndata\\global\\excel\\bin.txt\r\ndata\\global\\sfx\\hit.wav\r\n",
            ),
            (
                "data\\global\\excel\\skills.txt",
                b"skill\tId\nHydra\t62\nMeteor\t56\n",
            ),
            (
                "data\\global\\excel\\weapons.txt",
                b"name\tcode\nHydra Bow\t6lw\n",
            ),
            (
                "data\\global\\excel\\bin.txt",
                b"\x00\x01Hydra binary\x00",
            ),
            ("data\\global\\sfx\\hit.wav", b"Hydra sound"),
        ],
    );

    let mpq_without_listfile = write_mpq(
        tmp.path(),
        "nolist.mpq",
        &[("data\\global\\excel\\skills.txt", b"Hydra\t62\n")],
    );

    let profile = Profile {
        id: "empty".into(),
        name: "empty".into(),
        game_version: GameVersion::V113c,
        layers: vec![LayerSpec::Saves],
    };

    let replies = run(
        tmp.path(),
        &profile,
        &[
            call(
                1,
                "mpq_grep",
                json!({
                    "pattern": "hydra",
                    "mpq": mpq_with_listfile.to_str().unwrap(),
                }),
            ),
            call(
                2,
                "mpq_grep",
                json!({
                    "pattern": "hydra",
                    "mpq": mpq_without_listfile.to_str().unwrap(),
                }),
            ),
            call(3, "mpq_grep", json!({"pattern": ""})),
        ],
    );

    let ok = grep_json(&replies[0]);
    assert_eq!(ok["files_scanned"], 2);
    assert_eq!(ok["files_matched"], 2);
    assert_eq!(ok["files_unreadable"], 0);
    assert!(ok.get("unreadable_files").is_none());
    assert_eq!(ok["total_matches"], 2);
    assert_eq!(ok["truncated"], false);
    let matches = ok["matches"].as_array().unwrap();
    assert_eq!(matches[0]["file"], "data\\global\\excel\\skills.txt");
    assert_eq!(matches[0]["row_label"], "Hydra");
    assert_eq!(matches[1]["file"], "data\\global\\excel\\weapons.txt");
    assert_eq!(matches[1]["row_label"], "Hydra Bow");

    assert_eq!(replies[1]["result"]["isError"], true);
    let err = text_of(&replies[1]);
    assert!(
        err.contains("(listfile)"),
        "expected missing (listfile) error, got: {err}"
    );

    assert_eq!(replies[2]["result"]["isError"], true);
}
