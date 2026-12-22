//! Integration tests for the `tbl_lookup` and `tbl_search` MCP tools.
#![allow(clippy::unwrap_used, clippy::panic, clippy::expect_used)]

use std::io::Cursor;
use std::path::Path;

use d2_assets::mpq::hash_string;
use d2_assets::profile::LayerSpec;
use d2_assets::{GamePath, GameVersion, Profile};
use d2_formats::tbl::TblDoc;
use serde_json::{Value, json};

fn build_tbl(entries: &[(&str, &str)]) -> Vec<u8> {
    let mut doc = TblDoc::new();
    for (k, v) in entries {
        doc.add(k, v).unwrap();
    }
    doc.to_bytes().unwrap()
}

fn write_game_file(root: &Path, game_path: &str, bytes: &[u8]) {
    let p = GamePath::new(game_path).to_native(root);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, bytes).unwrap();
}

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

fn text_of(r: &Value) -> &str {
    r["result"]["content"][0]["text"].as_str().unwrap_or("")
}

fn json_of(r: &Value) -> Value {
    assert!(
        r["result"]["isError"].is_null(),
        "expected success, got error: {}",
        text_of(r)
    );
    serde_json::from_str(text_of(r)).unwrap()
}

fn is_error(r: &Value) -> bool {
    r["result"]["isError"].as_bool() == Some(true)
}

/// Minimal uncompressed v1 MPQ builder for standalone `mpq` parameter tests.
fn build_mpq(files: &[(&str, &[u8])]) -> Vec<u8> {
    fn mpq_encrypt(data: &mut [u8], mut key: u32) {
        let mut table = vec![0u32; 0x500];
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

    const HEADER_SIZE: usize = 0x20;
    const FLAG_SINGLE_UNIT: u32 = 0x0100_0000;
    const FLAG_EXISTS: u32 = 0x8000_0000;

    let mut body = Vec::new();
    let mut blocks = Vec::new();
    for &(_, data) in files {
        let pos = (HEADER_SIZE + body.len()) as u32;
        let len = data.len() as u32;
        blocks.push((pos, len, len, FLAG_EXISTS | FLAG_SINGLE_UNIT));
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
    for (a, b, locale, platform, block) in &hashes {
        hash_bytes.extend_from_slice(&a.to_le_bytes());
        hash_bytes.extend_from_slice(&b.to_le_bytes());
        hash_bytes.extend_from_slice(&locale.to_le_bytes());
        hash_bytes.extend_from_slice(&platform.to_le_bytes());
        hash_bytes.extend_from_slice(&block.to_le_bytes());
    }
    mpq_encrypt(&mut hash_bytes, hash_string("(hash table)", 3));

    let mut block_bytes = Vec::with_capacity(blocks.len() * 16);
    for (pos, csize, fsize, flags) in &blocks {
        block_bytes.extend_from_slice(&pos.to_le_bytes());
        block_bytes.extend_from_slice(&csize.to_le_bytes());
        block_bytes.extend_from_slice(&fsize.to_le_bytes());
        block_bytes.extend_from_slice(&flags.to_le_bytes());
    }
    mpq_encrypt(&mut block_bytes, hash_string("(block table)", 3));

    let hash_pos = (HEADER_SIZE + body.len()) as u32;
    let block_pos = hash_pos + hash_bytes.len() as u32;
    let archive_size = block_pos + block_bytes.len() as u32;

    let mut out = Vec::with_capacity(archive_size as usize);
    out.extend_from_slice(b"MPQ\x1a");
    out.extend_from_slice(&(HEADER_SIZE as u32).to_le_bytes());
    out.extend_from_slice(&archive_size.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes()); // v1
    out.extend_from_slice(&3u16.to_le_bytes()); // sector_shift = 3 (4096)
    out.extend_from_slice(&hash_pos.to_le_bytes());
    out.extend_from_slice(&block_pos.to_le_bytes());
    out.extend_from_slice(&(n as u32).to_le_bytes());
    out.extend_from_slice(&(blocks.len() as u32).to_le_bytes());
    out.extend_from_slice(&body);
    out.extend_from_slice(&hash_bytes);
    out.extend_from_slice(&block_bytes);
    out
}

fn setup_stack_profile() -> (tempfile::TempDir, Profile) {
    let tmp = tempfile::tempdir().unwrap();
    let base_dir = tmp.path().join("base");
    let mod_dir = tmp.path().join("mod");

    write_game_file(
        &base_dir,
        r"data\local\lng\eng\string.tbl",
        &build_tbl(&[
            ("shared_all", "From String"),
            ("shared_exp", "From String Exp"),
            ("only_string", "Base Sword"),
            ("k_override", "Old Fire Sword"),
            ("k_replaced_away", "Shadowed Dragon"),
            ("k_exp_override", "String Gem"),
        ]),
    );
    write_game_file(
        &base_dir,
        r"data\local\lng\eng\expansionstring.tbl",
        &build_tbl(&[
            ("shared_all", "From Expansion"),
            ("shared_exp", "From Expansion"),
            ("only_exp", "Siege on Harrogath"),
            ("k_exp_override", "Expansion Gem"),
        ]),
    );
    write_game_file(
        &base_dir,
        r"data\local\lng\eng\patchstring.tbl",
        &build_tbl(&[("shared_all", "From Base Patch")]),
    );
    // Higher-priority mod layer overrides patchstring.tbl.
    write_game_file(
        &mod_dir,
        r"data\local\lng\eng\patchstring.tbl",
        &build_tbl(&[
            ("shared_all", "From Mod Patch"),
            ("only_patch", "Uber Tristram"),
            ("k_override", "New Fire Blade"),
            ("k_replaced_away", "Ordinary Helm"),
            ("AmaOnly", "(Amazon Only)"),
        ]),
    );

    // Secondary language directory to verify `lang` parameter.
    write_game_file(
        &base_dir,
        r"data\local\lng\deu\string.tbl",
        &build_tbl(&[("only_string", "Basis Schwert")]),
    );

    let profile = Profile {
        id: "tbl-test".into(),
        name: "tbl-test".into(),
        game_version: GameVersion::V113c,
        layers: vec![
            LayerSpec::Saves,
            LayerSpec::Folder { path: mod_dir },
            LayerSpec::Folder { path: base_dir },
        ],
    };
    (tmp, profile)
}

#[test]
fn tools_list_advertises_tbl_tools() {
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
    assert!(names.contains(&"tbl_lookup"), "missing tbl_lookup");
    assert!(names.contains(&"tbl_search"), "missing tbl_search");
}

#[test]
fn tbl_lookup_priority_single_batch_missing_and_ids() {
    let (tmp, profile) = setup_stack_profile();
    let replies = run(
        tmp.path(),
        &profile,
        &[
            call(1, "tbl_lookup", json!({"key": "shared_all"})),
            call(
                2,
                "tbl_lookup",
                json!({"keys": ["shared_all", "shared_exp", "only_string", "only_exp", "only_patch", "missing_key"]}),
            ),
            call(3, "tbl_lookup", json!({"id": 0})),
            call(4, "tbl_lookup", json!({"id": 10_001})),
            call(5, "tbl_lookup", json!({"id": 20_002})),
            call(6, "tbl_lookup", json!({"id": 29_999})),
        ],
    );

    // Single key: patchstring (from mod layer) beats expansionstring beats string.
    let r1 = json_of(&replies[0]);
    assert_eq!(r1["results"]["shared_all"]["found"], true);
    assert_eq!(r1["results"]["shared_all"]["value"], "From Mod Patch");
    assert_eq!(r1["results"]["shared_all"]["table"], "patchstring.tbl");
    assert!(
        r1["results"]["shared_all"]["source"]
            .as_str()
            .unwrap()
            .contains("mod"),
        "expected mod layer source, got {}",
        r1["results"]["shared_all"]["source"]
    );

    let loaded = r1["tables_loaded"].as_array().unwrap();
    let loaded_names: Vec<&str> = loaded
        .iter()
        .map(|t| t["table"].as_str().unwrap())
        .collect();
    assert_eq!(
        loaded_names,
        vec!["patchstring.tbl", "expansionstring.tbl", "string.tbl"]
    );

    // Batch lookup + missing key.
    let r2 = json_of(&replies[1]);
    assert_eq!(r2["results"]["shared_all"]["value"], "From Mod Patch");
    assert_eq!(r2["results"]["shared_all"]["table"], "patchstring.tbl");
    assert_eq!(r2["results"]["shared_exp"]["value"], "From Expansion");
    assert_eq!(r2["results"]["shared_exp"]["table"], "expansionstring.tbl");
    assert_eq!(r2["results"]["only_string"]["value"], "Base Sword");
    assert_eq!(r2["results"]["only_string"]["table"], "string.tbl");
    assert_eq!(r2["results"]["only_exp"]["value"], "Siege on Harrogath");
    assert_eq!(r2["results"]["only_exp"]["table"], "expansionstring.tbl");
    assert_eq!(r2["results"]["only_patch"]["value"], "Uber Tristram");
    assert_eq!(r2["results"]["only_patch"]["table"], "patchstring.tbl");
    assert_eq!(r2["results"]["missing_key"]["found"], false);
    assert!(r2["results"]["missing_key"]["value"].is_null());

    // Numeric string ID lookups across all 3 offset ranges.
    let r3 = json_of(&replies[2]);
    assert_eq!(r3["id_result"]["found"], true);
    assert_eq!(r3["id_result"]["key"], "shared_all");
    assert_eq!(r3["id_result"]["value"], "From String");
    assert_eq!(r3["id_result"]["table"], "string.tbl");

    let r4 = json_of(&replies[3]);
    assert_eq!(r4["id_result"]["found"], true);
    assert_eq!(r4["id_result"]["key"], "only_patch");
    assert_eq!(r4["id_result"]["value"], "Uber Tristram");
    assert_eq!(r4["id_result"]["table"], "patchstring.tbl");

    let r5 = json_of(&replies[4]);
    assert_eq!(r5["id_result"]["found"], true);
    assert_eq!(r5["id_result"]["key"], "only_exp");
    assert_eq!(r5["id_result"]["value"], "Siege on Harrogath");
    assert_eq!(r5["id_result"]["table"], "expansionstring.tbl");

    let r6 = json_of(&replies[5]);
    assert_eq!(r6["id_result"]["found"], false);
}

#[test]
fn tbl_search_fields_dedup_and_pagination() {
    let (tmp, profile) = setup_stack_profile();
    let replies = run(
        tmp.path(),
        &profile,
        &[
            // Default field ("value"): "FIRE" matches overridden k_override ONCE with patchstring value.
            call(1, "tbl_search", json!({"query": "FIRE"})),
            // Old value "Dragon" in string.tbl was overridden in patchstring.tbl -> 0 matches!
            call(2, "tbl_search", json!({"query": "dragon"})),
            // "gem" matches k_exp_override ONCE with expansionstring value.
            call(3, "tbl_search", json!({"query": "gem"})),
            // field="key": "shared" matches shared_all and shared_exp (deduplicated!).
            call(4, "tbl_search", json!({"query": "SHARED", "field": "key"})),
            // field="both": "ama" matches key "AmaOnly" and value "(Amazon Only)" once.
            call(5, "tbl_search", json!({"query": "ama", "field": "both"})),
            // Pagination: search "o" across values (multiple hits), page size 2.
            call(
                6,
                "tbl_search",
                json!({"query": "", "offset": 0, "limit": 3}),
            ),
            call(
                7,
                "tbl_search",
                json!({"query": "", "offset": 3, "limit": 3}),
            ),
            call(
                8,
                "tbl_search",
                json!({"query": "", "offset": 6, "limit": 10}),
            ),
            call(
                9,
                "tbl_search",
                json!({"query": "", "offset": 99, "limit": 5}),
            ),
        ],
    );

    let r1 = json_of(&replies[0]);
    assert_eq!(r1["field"], "value");
    assert_eq!(r1["total_matches"], 1);
    assert_eq!(r1["truncated"], false);
    assert_eq!(
        r1["matches"],
        json!([{"key": "k_override", "value": "New Fire Blade", "table": "patchstring.tbl"}])
    );

    let r2 = json_of(&replies[1]);
    assert_eq!(r2["total_matches"], 0);
    assert_eq!(r2["matches"], json!([]));

    let r3 = json_of(&replies[2]);
    assert_eq!(r3["total_matches"], 1);
    assert_eq!(
        r3["matches"],
        json!([{"key": "k_exp_override", "value": "Expansion Gem", "table": "expansionstring.tbl"}])
    );

    let r4 = json_of(&replies[3]);
    assert_eq!(r4["field"], "key");
    assert_eq!(r4["total_matches"], 2);
    assert_eq!(
        r4["matches"],
        json!([
            {"key": "shared_all", "value": "From Mod Patch", "table": "patchstring.tbl"},
            {"key": "shared_exp", "value": "From Expansion", "table": "expansionstring.tbl"},
        ])
    );

    let r5 = json_of(&replies[4]);
    assert_eq!(r5["field"], "both");
    assert_eq!(r5["total_matches"], 1);
    assert_eq!(r5["matches"][0]["key"], "AmaOnly");

    // 9 unique keys total across all 3 tables:
    // AmaOnly, k_exp_override, k_override, k_replaced_away, only_exp, only_patch, only_string, shared_all, shared_exp
    let p1 = json_of(&replies[5]);
    let p2 = json_of(&replies[6]);
    let p3 = json_of(&replies[7]);
    let p4 = json_of(&replies[8]);
    assert_eq!(p1["total_matches"], 9);
    assert_eq!(p1["offset"], 0);
    assert_eq!(p1["limit"], 3);
    assert_eq!(p1["truncated"], true);
    assert_eq!(p1["matches"].as_array().unwrap().len(), 3);

    assert_eq!(p2["total_matches"], 9);
    assert_eq!(p2["offset"], 3);
    assert_eq!(p2["truncated"], true);
    assert_eq!(p2["matches"].as_array().unwrap().len(), 3);

    assert_eq!(p3["total_matches"], 9);
    assert_eq!(p3["offset"], 6);
    assert_eq!(p3["truncated"], false);
    assert_eq!(p3["matches"].as_array().unwrap().len(), 3);

    let all_keys: Vec<&str> = [&p1, &p2, &p3]
        .iter()
        .flat_map(|p| p["matches"].as_array().unwrap().iter())
        .map(|m| m["key"].as_str().unwrap())
        .collect();
    assert_eq!(
        all_keys,
        vec![
            "AmaOnly",
            "k_exp_override",
            "k_override",
            "k_replaced_away",
            "only_exp",
            "only_patch",
            "only_string",
            "shared_all",
            "shared_exp",
        ]
    );

    assert_eq!(p4["total_matches"], 9);
    assert_eq!(p4["truncated"], false);
    assert_eq!(p4["matches"], json!([]));
}

#[test]
fn tbl_explicit_game_path_disk_path_and_lang() {
    let (tmp, profile) = setup_stack_profile();
    let disk_tbl = tmp.path().join("custom.tbl");
    std::fs::write(
        &disk_tbl,
        build_tbl(&[("disk_k1", "Disk Alpha"), ("disk_k2", "Disk Beta")]),
    )
    .unwrap();

    let replies = run(
        tmp.path(),
        &profile,
        &[
            // Explicit game path bypasses higher-priority patchstring.tbl.
            call(
                1,
                "tbl_lookup",
                json!({"key": "shared_all", "tbl": "data/local/lng/eng/string.tbl"}),
            ),
            // Explicit game path for tbl_search sees old unoverridden value.
            call(
                2,
                "tbl_search",
                json!({"query": "dragon", "tbl": r"data\local\lng\eng\string.tbl"}),
            ),
            // Explicit disk path for tbl_lookup (with both key and local id).
            call(
                3,
                "tbl_lookup",
                json!({"key": "disk_k1", "id": 1, "tbl": disk_tbl.to_str().unwrap()}),
            ),
            // Explicit disk path for tbl_search.
            call(
                4,
                "tbl_search",
                json!({"query": "beta", "tbl": disk_tbl.to_str().unwrap()}),
            ),
            // Non-default language.
            call(
                5,
                "tbl_lookup",
                json!({"key": "only_string", "lang": "deu"}),
            ),
            // Explicit patchstring.tbl accepts both local ID (0) and global offset ID (10001).
            call(
                6,
                "tbl_lookup",
                json!({"id": 10_001, "tbl": "data/local/lng/eng/patchstring.tbl"}),
            ),
        ],
    );

    let r1 = json_of(&replies[0]);
    assert_eq!(r1["results"]["shared_all"]["value"], "From String");
    assert_eq!(r1["results"]["shared_all"]["table"], "string.tbl");
    assert_eq!(r1["tables_loaded"].as_array().unwrap().len(), 1);

    let r2 = json_of(&replies[1]);
    assert_eq!(r2["total_matches"], 1);
    assert_eq!(r2["matches"][0]["key"], "k_replaced_away");
    assert_eq!(r2["matches"][0]["value"], "Shadowed Dragon");

    let r3 = json_of(&replies[2]);
    assert_eq!(r3["results"]["disk_k1"]["value"], "Disk Alpha");
    assert_eq!(r3["results"]["disk_k1"]["table"], "custom.tbl");
    assert_eq!(r3["id_result"]["found"], true);
    assert_eq!(r3["id_result"]["key"], "disk_k2");
    assert_eq!(r3["id_result"]["value"], "Disk Beta");

    let r4 = json_of(&replies[3]);
    assert_eq!(r4["total_matches"], 1);
    assert_eq!(r4["matches"][0]["key"], "disk_k2");
    assert_eq!(r4["matches"][0]["table"], "custom.tbl");

    let r5 = json_of(&replies[4]);
    assert_eq!(r5["results"]["only_string"]["value"], "Basis Schwert");
    assert_eq!(r5["tables_loaded"].as_array().unwrap().len(), 1);

    let r6 = json_of(&replies[5]);
    assert_eq!(r6["id_result"]["found"], true);
    assert_eq!(r6["id_result"]["key"], "only_patch");
    assert_eq!(r6["id_result"]["value"], "Uber Tristram");
}

#[test]
fn tbl_standalone_mpq_lookup_and_search() {
    let tmp = tempfile::tempdir().unwrap();
    let mpq_path = tmp.path().join("Patch_D2.mpq");
    let patch_bytes = build_tbl(&[
        ("k1", "Patch Override"),
        ("mpq_only", "Inside Standalone MPQ"),
    ]);
    let base_bytes = build_tbl(&[("k1", "Base Value"), ("k2", "From Base In MPQ")]);
    let mpq_bytes = build_mpq(&[
        (r"data\local\lng\eng\patchstring.tbl", &patch_bytes),
        (r"data\local\lng\eng\string.tbl", &base_bytes),
    ]);
    std::fs::write(&mpq_path, mpq_bytes).unwrap();

    // Empty profile overlay: all data must come from the standalone MPQ.
    let profile = Profile {
        id: "empty".into(),
        name: "empty".into(),
        game_version: GameVersion::V113c,
        layers: vec![LayerSpec::Saves],
    };
    let mpq_str = mpq_path.to_str().unwrap();
    let replies = run(
        tmp.path(),
        &profile,
        &[
            call(
                1,
                "tbl_lookup",
                json!({"keys": ["k1", "k2", "mpq_only"], "mpq": mpq_str}),
            ),
            call(
                2,
                "tbl_lookup",
                json!({"key": "k1", "tbl": "data/local/lng/eng/string.tbl", "mpq": mpq_str}),
            ),
            call(3, "tbl_search", json!({"query": "mpq", "mpq": mpq_str})),
            call(
                4,
                "tbl_lookup",
                json!({"key": "k1", "mpq": tmp.path().join("missing.mpq").to_str().unwrap()}),
            ),
        ],
    );

    let r1 = json_of(&replies[0]);
    assert_eq!(r1["results"]["k1"]["value"], "Patch Override");
    assert_eq!(r1["results"]["k1"]["table"], "patchstring.tbl");
    assert_eq!(r1["results"]["k1"]["source"], "Patch_D2.mpq");
    assert_eq!(r1["results"]["k2"]["value"], "From Base In MPQ");
    assert_eq!(r1["results"]["k2"]["table"], "string.tbl");
    assert_eq!(r1["results"]["mpq_only"]["value"], "Inside Standalone MPQ");

    let r2 = json_of(&replies[1]);
    assert_eq!(r2["results"]["k1"]["value"], "Base Value");
    assert_eq!(r2["results"]["k1"]["table"], "string.tbl");

    let r3 = json_of(&replies[2]);
    assert_eq!(r3["total_matches"], 2);
    assert_eq!(r3["matches"][0]["key"], "k2");
    assert_eq!(r3["matches"][1]["key"], "mpq_only");

    assert!(is_error(&replies[3]));
}

#[test]
fn tbl_validation_errors() {
    let (tmp, profile) = setup_stack_profile();
    let too_many: Vec<String> = (0..201).map(|i| format!("k{i}")).collect();
    let replies = run(
        tmp.path(),
        &profile,
        &[
            // Missing key, keys, and id.
            call(1, "tbl_lookup", json!({})),
            // Too many keys (> 200).
            call(2, "tbl_lookup", json!({"keys": too_many})),
            // Non-string entry in keys.
            call(3, "tbl_lookup", json!({"keys": ["ok", 42]})),
            // Invalid lang with path traversal.
            call(4, "tbl_lookup", json!({"key": "x", "lang": "../eng"})),
            // Missing language.
            call(5, "tbl_lookup", json!({"key": "x", "lang": "kor"})),
            // Missing query.
            call(6, "tbl_search", json!({})),
            // Invalid field.
            call(7, "tbl_search", json!({"query": "x", "field": "invalid"})),
            // Limit above 500.
            call(8, "tbl_search", json!({"query": "x", "limit": 501})),
            // Limit below 1.
            call(9, "tbl_search", json!({"query": "x", "limit": 0})),
            // Negative offset.
            call(10, "tbl_search", json!({"query": "x", "offset": -1})),
            // Missing explicit tbl.
            call(
                11,
                "tbl_lookup",
                json!({"key": "x", "tbl": "data/local/lng/eng/nope.tbl"}),
            ),
        ],
    );
    for (i, reply) in replies.iter().enumerate() {
        assert!(is_error(reply), "call {} should fail: {reply}", i + 1);
    }
}
