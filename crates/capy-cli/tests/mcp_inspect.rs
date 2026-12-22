//! Integration tests for the `inspect_d2_file` MCP tool across all supported
//! Diablo II formats, sources (profile overlay, standalone `.mpq`, disk),
//! format overrides, and error paths.
#![allow(clippy::unwrap_used, clippy::panic, clippy::expect_used)]

use std::io::Cursor;
use std::path::Path;

use d2_assets::mpq::hash_string;
use d2_assets::profile::LayerSpec;
use d2_assets::{GameVersion, Profile};
use d2_formats::IndexedImage;
use d2_formats::cof::{Cof, CofLayer};
use d2_formats::dc6::Dc6;
use d2_formats::dcc::Dcc;
use d2_formats::ds1::{Ds1, Group, Object};
use d2_formats::dt1::{Block, Dt1, Tile};
use d2_formats::tbl::TblDoc;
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

fn call(id: u32, args: Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": "tools/call",
        "params": {
            "name": "inspect_d2_file",
            "arguments": args
        }
    })
}

fn parse_ok_json(reply: &Value) -> Value {
    assert!(
        reply["result"]["isError"].is_null(),
        "expected success, got error: {}",
        reply["result"]["content"][0]["text"]
    );
    let text = reply["result"]["content"][0]["text"].as_str().unwrap();
    serde_json::from_str(text).unwrap()
}

fn assert_error(reply: &Value) -> String {
    assert_eq!(reply["result"]["isError"], json!(true), "expected isError");
    reply["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .to_owned()
}

fn write_game_file(root: &Path, rel: &str, bytes: &[u8]) {
    let mut p = root.to_path_buf();
    for part in rel.split(['/', '\\']) {
        p.push(part);
    }
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, bytes).unwrap();
}

// ------------------------------------------------------------------ synthetic fixtures

fn sample_ds1_bytes() -> Vec<u8> {
    let mut ds1 = Ds1::new(8, 6, 1);
    ds1.tag_type = 1;
    ds1.tag = Some(d2_formats::Grid::new(8, 6));
    ds1.add_floor_layer().unwrap();
    ds1.add_wall_layer().unwrap();
    ds1.files = vec![
        b"c:\\d2\\data\\global\\tiles\\act2\\town\\floor.tg1".to_vec(),
        b"c:\\d2\\data\\global\\tiles\\act2\\town\\walls.tg1".to_vec(),
        b"DS1EDIT_WRKSPC_META".to_vec(),
    ];
    ds1.objects = vec![
        Object {
            kind: 2,
            id: 10,
            x: 5,
            y: 5,
            flags: 0,
        },
        Object {
            kind: 2,
            id: 10,
            x: 15,
            y: 10,
            flags: 0,
        },
        Object {
            kind: 1,
            id: 3,
            x: 20,
            y: 20,
            flags: 0,
        },
    ];
    ds1.groups = vec![Group {
        x: 0,
        y: 0,
        width: 4,
        height: 4,
        unknown: 0,
    }];
    ds1.to_bytes().unwrap()
}

fn sample_dt1_bytes(tile_count: usize) -> Vec<u8> {
    let mut tiles = Vec::with_capacity(tile_count);
    for i in 0..tile_count {
        let orient = if i % 3 == 0 {
            0
        } else if i % 3 == 1 {
            1
        } else {
            13
        };
        let mut img = IndexedImage::new(32, 15, 0, 0);
        img.pixels[0] = 5;
        img.alpha[0] = 255;
        let block = Block::isometric(0, 0, 0, 0, &img);
        tiles.push(Tile {
            orientation: orient,
            main_index: (i / 4) as i32,
            sub_index: (i % 4) as i32,
            width: 160,
            height: -80,
            rarity: (i % 5) as i32,
            blocks: vec![block],
            ..Tile::default()
        });
    }
    let dt1 = Dt1 {
        version: (7, 6),
        tiles,
    };
    dt1.to_bytes().unwrap()
}

fn sample_sprite_frames() -> Vec<Vec<IndexedImage>> {
    let make = |w: u32, h: u32, ox: i32, oy: i32, color: u8| {
        let mut img = IndexedImage::new(w, h, ox, oy);
        img.pixels.fill(color);
        img.alpha.fill(255);
        img
    };
    vec![
        vec![make(8, 6, -4, -6, 12), make(10, 8, -5, -7, 13)],
        vec![make(6, 4, -2, -3, 14), make(6, 5, -2, -4, 15)],
    ]
}

fn sample_dc6_bytes() -> Vec<u8> {
    Dc6::from_frames(&sample_sprite_frames())
        .unwrap()
        .to_bytes()
        .unwrap()
}

fn sample_dcc_bytes() -> Vec<u8> {
    Dcc::from_frames(&sample_sprite_frames())
        .unwrap()
        .to_bytes()
        .unwrap()
}

fn sample_cof_bytes() -> Vec<u8> {
    let layers = vec![
        CofLayer {
            component: 1, // TR
            shadow: 1,
            selectable: 1,
            transparent: 0,
            draw_effect: 0,
            weapon_class: *b"HTH\0",
        },
        CofLayer {
            component: 0, // HD
            shadow: 0,
            selectable: 0,
            transparent: 1,
            draw_effect: 3,
            weapon_class: *b"1HS\0",
        },
    ];
    let directions = 2u8;
    let frames = 3u8;
    let mut layer_order = Vec::with_capacity(usize::from(directions) * usize::from(frames) * 2);
    for _ in 0..(usize::from(directions) * usize::from(frames)) {
        layer_order.extend_from_slice(&[1, 0]);
    }
    let cof = Cof {
        directions,
        frames_per_direction: frames,
        layers,
        keyframes: vec![0; usize::from(frames)],
        layer_order,
        missing_bytes: 0,
        header: Cof::object_header(-12, 18, -40, 6, 256),
        trailing: Vec::new(),
    };
    cof.to_bytes().unwrap()
}

fn sample_tbl_bytes(count: usize) -> Vec<u8> {
    let mut doc = TblDoc::new();
    for i in 0..count {
        doc.add(&format!("key_{i:02}"), &format!("Value {i:02}"))
            .unwrap();
    }
    doc.to_bytes().unwrap()
}

fn sample_animdata_bytes(count: usize) -> Vec<u8> {
    let mut out = Vec::new();
    // Write in two blocks to exercise multi-block parsing.
    let first = count / 2;
    let second = count - first;
    for (start, len) in [(0, first), (first, second)] {
        out.extend_from_slice(&(len as i32).to_le_bytes());
        for i in start..(start + len) {
            let mut rec = [0u8; 160];
            let name = format!("A{i:02}NUHTH");
            let nb = name.as_bytes();
            rec[..nb.len().min(8)].copy_from_slice(&nb[..nb.len().min(8)]);
            rec[8..12].copy_from_slice(&(8u32 + (i as u32 % 8)).to_le_bytes());
            rec[12..16].copy_from_slice(&(200u32 + i as u32 * 4).to_le_bytes());
            out.extend_from_slice(&rec);
        }
    }
    out
}

fn sample_pal_dat_bytes() -> Vec<u8> {
    // pal.dat stores 256 triplets in BGR order.
    let mut out = vec![0u8; 768];
    // index 0: #000000
    // index 1: RGB(0x11, 0x22, 0x33) => BGR(0x33, 0x22, 0x11)
    out[3] = 0x33;
    out[4] = 0x22;
    out[5] = 0x11;
    // index 2: RGB(0xAA, 0xBB, 0xCC) => BGR(0xCC, 0xBB, 0xAA)
    out[6] = 0xCC;
    out[7] = 0xBB;
    out[8] = 0xAA;
    out
}

fn sample_pl2_bytes() -> Vec<u8> {
    let mut out = vec![0u8; 443_175];
    // Base palette at offset 0: 256 x (R, G, B, 0).
    // index 1: RGB(0xDE, 0xAD, 0xBE)
    out[4] = 0xDE;
    out[5] = 0xAD;
    out[6] = 0xBE;
    out[7] = 0x00;
    out
}

// ------------------------------------------------------------------ minimal MPQ builder

fn mpq_encrypt(data: &mut [u8], mut key: u32) {
    let mut table = [0u32; 0x500];
    let mut seed: u32 = 0x0010_0001;
    for i in 0..0x100usize {
        let mut j = i;
        for _ in 0..5 {
            seed = (seed * 125 + 3) % 0x002A_AAAB;
            let hi = (seed & 0xFFFF) << 16;
            seed = (seed * 125 + 3) % 0x002A_AAAB;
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

fn build_stored_mpq(files: &[(&str, &[u8])]) -> Vec<u8> {
    const HEADER_SIZE: usize = 0x20;
    const FLAG_EXISTS: u32 = 0x8000_0000;
    const FLAG_SINGLE_UNIT: u32 = 0x0100_0000;

    let mut body = Vec::new();
    let mut blocks = Vec::new();
    for &(_, data) in files {
        let pos = HEADER_SIZE + body.len();
        blocks.push((
            pos as u32,
            data.len() as u32,
            data.len() as u32,
            FLAG_EXISTS | FLAG_SINGLE_UNIT,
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

    let hash_pos = HEADER_SIZE + body.len();
    let block_pos = hash_pos + hash_bytes.len();
    let archive_size = block_pos + block_bytes.len();

    let mut out = Vec::with_capacity(archive_size);
    out.extend_from_slice(b"MPQ\x1a");
    out.extend_from_slice(&(HEADER_SIZE as u32).to_le_bytes());
    out.extend_from_slice(&(archive_size as u32).to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes()); // v1
    out.extend_from_slice(&3u16.to_le_bytes()); // sector_shift (4096)
    out.extend_from_slice(&(hash_pos as u32).to_le_bytes());
    out.extend_from_slice(&(block_pos as u32).to_le_bytes());
    out.extend_from_slice(&(n as u32).to_le_bytes());
    out.extend_from_slice(&(blocks.len() as u32).to_le_bytes());
    out.extend_from_slice(&body);
    out.extend_from_slice(&hash_bytes);
    out.extend_from_slice(&block_bytes);
    out
}

// ------------------------------------------------------------------ tests

#[test]
fn tools_list_advertises_inspect_d2_file() {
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
        &[json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"})],
    );
    let tools = replies[0]["result"]["tools"].as_array().unwrap();
    let tool = tools
        .iter()
        .find(|t| t["name"] == "inspect_d2_file")
        .expect("inspect_d2_file should be listed");
    let props = &tool["inputSchema"]["properties"];
    assert!(props["path"].is_object());
    assert!(props["mpq"].is_object());
    assert!(props["format"].is_object());
    assert_eq!(tool["inputSchema"]["required"], json!(["path"]));
}

#[test]
fn inspect_all_formats_via_overlay() {
    let tmp = tempfile::tempdir().unwrap();
    let data_dir = tmp.path().join("game_layer");

    let ds1_bytes = sample_ds1_bytes();
    let dt1_bytes = sample_dt1_bytes(68);
    let dc6_bytes = sample_dc6_bytes();
    let dcc_bytes = sample_dcc_bytes();
    let cof_bytes = sample_cof_bytes();
    let tbl_bytes = sample_tbl_bytes(25);
    let anim_bytes = sample_animdata_bytes(22);
    let pal_bytes = sample_pal_dat_bytes();
    let pl2_bytes = sample_pl2_bytes();
    let txt_bytes = b"Name\tId\tAct\r\nTown\t1\t1\r\nCave\t2\t1\r\n";
    let unknown_bin: Vec<u8> = (0u8..48).map(|i| i.wrapping_mul(7)).collect();
    let unknown_utf8 = b"hello world\nsecond line\n";

    write_game_file(
        &data_dir,
        "data/global/tiles/act2/town/test.ds1",
        &ds1_bytes,
    );
    write_game_file(
        &data_dir,
        "data/global/tiles/act2/town/floor.dt1",
        &dt1_bytes,
    );
    write_game_file(&data_dir, "data/global/ui/panel/inv.dc6", &dc6_bytes);
    write_game_file(
        &data_dir,
        "data/global/monsters/sk/tr/sktrlitnuhth.dcc",
        &dcc_bytes,
    );
    write_game_file(
        &data_dir,
        "data/global/monsters/sk/cof/sknuhth.cof",
        &cof_bytes,
    );
    write_game_file(&data_dir, "data/local/lng/eng/string.tbl", &tbl_bytes);
    write_game_file(&data_dir, "data/global/animdata.d2", &anim_bytes);
    write_game_file(&data_dir, "data/global/palette/act1/pal.dat", &pal_bytes);
    write_game_file(&data_dir, "data/global/palette/act1/pal.pl2", &pl2_bytes);
    write_game_file(&data_dir, "data/global/excel/levels.txt", txt_bytes);
    write_game_file(&data_dir, "data/global/misc/raw.bin", &unknown_bin);
    write_game_file(&data_dir, "data/global/misc/notes.cfg", unknown_utf8);

    let profile = Profile {
        id: "t".into(),
        name: "t".into(),
        game_version: GameVersion::V113c,
        layers: vec![
            LayerSpec::Saves,
            LayerSpec::Folder {
                path: data_dir.clone(),
            },
        ],
    };

    let replies = run(
        tmp.path(),
        &profile,
        &[
            call(1, json!({"path": "data/global/tiles/act2/town/test.ds1"})),
            call(2, json!({"path": "data/global/tiles/act2/town/floor.dt1"})),
            call(3, json!({"path": "data/global/ui/panel/inv.dc6"})),
            call(
                4,
                json!({"path": "data/global/monsters/sk/tr/sktrlitnuhth.dcc"}),
            ),
            call(
                5,
                json!({"path": "data/global/monsters/sk/cof/sknuhth.cof"}),
            ),
            call(6, json!({"path": "data/local/lng/eng/string.tbl"})),
            call(7, json!({"path": "data/global/animdata.d2"})),
            call(8, json!({"path": "data/global/palette/act1/pal.dat"})),
            call(9, json!({"path": "data/global/palette/act1/pal.pl2"})),
            call(10, json!({"path": "data/global/excel/levels.txt"})),
            call(11, json!({"path": "data/global/misc/raw.bin"})),
            call(12, json!({"path": "data/global/misc/notes.cfg"})),
        ],
    );

    // 1. DS1
    let r = parse_ok_json(&replies[0]);
    assert_eq!(r["path"], "data/global/tiles/act2/town/test.ds1");
    assert_eq!(r["source"], data_dir.to_str().unwrap());
    assert_eq!(r["size_bytes"], ds1_bytes.len());
    assert_eq!(r["format"], "ds1");
    let d = &r["details"];
    assert_eq!(d["version"], 18);
    assert_eq!(d["width"], 8);
    assert_eq!(d["height"], 6);
    assert_eq!(d["act"], 1);
    assert_eq!(d["tag_type"], 1);
    assert_eq!(d["floor_layers"], 2);
    assert_eq!(d["wall_layers"], 2);
    assert_eq!(d["shadow_layers"], 1);
    assert_eq!(d["tag_layers"], 1);
    assert_eq!(
        d["dt1_files"],
        json!([
            "c:\\d2\\data\\global\\tiles\\act2\\town\\floor.tg1",
            "c:\\d2\\data\\global\\tiles\\act2\\town\\walls.tg1"
        ])
    );
    assert_eq!(d["object_count"], 3);
    assert_eq!(
        d["objects_summary"],
        json!([
            {"type": 1, "id": 3, "count": 1},
            {"type": 2, "id": 10, "count": 2},
        ])
    );
    assert_eq!(d["group_count"], 1);

    // 2. DT1
    let r = parse_ok_json(&replies[1]);
    assert_eq!(r["format"], "dt1");
    assert_eq!(r["size_bytes"], dt1_bytes.len());
    let d = &r["details"];
    assert_eq!(d["version"], json!({"major": 7, "flags": 6}));
    assert_eq!(d["tile_count"], 68);
    assert_eq!(d["orientation_breakdown"]["0"], 23);
    assert_eq!(d["orientation_breakdown"]["1"], 23);
    assert_eq!(d["orientation_breakdown"]["13"], 22);
    assert_eq!(d["tiles"].as_array().unwrap().len(), 64);
    assert_eq!(d["tiles_truncated"], true);
    assert_eq!(d["tiles"][0]["index"], 0);
    assert_eq!(d["tiles"][0]["orientation"], 0);
    assert_eq!(d["tiles"][0]["width"], 160);
    assert_eq!(d["tiles"][0]["height"], -80);
    assert_eq!(d["tiles"][0]["block_count"], 1);

    // 3. DC6
    let r = parse_ok_json(&replies[2]);
    assert_eq!(r["format"], "dc6");
    let d = &r["details"];
    assert_eq!(d["version"], 6);
    assert_eq!(d["directions"], 2);
    assert_eq!(d["frames_per_direction"], 2);
    assert_eq!(d["total_frames"], 4);
    assert_eq!(d["frames"].as_array().unwrap().len(), 4);
    assert_eq!(d["frames"][0]["width"], 8);
    assert_eq!(d["frames"][0]["height"], 6);
    assert_eq!(d["frames"][0]["offset_x"], -4);

    // 4. DCC
    let r = parse_ok_json(&replies[3]);
    assert_eq!(r["format"], "dcc");
    let d = &r["details"];
    assert_eq!(d["directions"], 2);
    assert_eq!(d["frames_per_direction"], 2);
    let bboxes = d["direction_bboxes"].as_array().unwrap();
    assert_eq!(bboxes.len(), 2);
    assert_eq!(bboxes[0]["direction"], 0);
    assert_eq!(bboxes[0]["frame_count"], 2);
    assert!(bboxes[0]["width"].as_u64().unwrap() >= 10);
    assert!(bboxes[0]["height"].as_u64().unwrap() >= 8);

    // 5. COF
    let r = parse_ok_json(&replies[4]);
    assert_eq!(r["format"], "cof");
    let d = &r["details"];
    assert_eq!(d["layer_count"], 2);
    assert_eq!(d["frames_per_direction"], 3);
    assert_eq!(d["directions"], 2);
    assert_eq!(d["speed"], 256);
    assert_eq!(
        d["bounding_box"],
        json!({"x_min": -12, "x_max": 18, "y_min": -40, "y_max": 6})
    );
    let layers = d["layers"].as_array().unwrap();
    assert_eq!(layers.len(), 2);
    assert_eq!(layers[0]["component"], 1);
    assert_eq!(layers[0]["component_code"], "TR");
    assert_eq!(layers[0]["weapon_class"], "hth");
    assert_eq!(layers[0]["shadow"], true);
    assert_eq!(layers[0]["selectable"], true);
    assert_eq!(layers[0]["transparent"], false);
    assert_eq!(layers[1]["component"], 0);
    assert_eq!(layers[1]["component_code"], "HD");
    assert_eq!(layers[1]["weapon_class"], "1hs");
    assert_eq!(layers[1]["transparent"], true);

    // 6. TBL
    let r = parse_ok_json(&replies[5]);
    assert_eq!(r["format"], "tbl");
    let d = &r["details"];
    assert_eq!(d["entry_count"], 25);
    assert_eq!(d["sample"].as_array().unwrap().len(), 20);
    assert_eq!(d["truncated"], true);
    let sample = d["sample"].as_array().unwrap();
    assert!(
        sample
            .iter()
            .all(|e| e["key"].is_string() && e["value"].is_string())
    );

    // 7. AnimData.d2
    let r = parse_ok_json(&replies[6]);
    assert_eq!(r["format"], "animdata");
    let d = &r["details"];
    assert_eq!(d["record_count"], 22);
    assert_eq!(d["sample"].as_array().unwrap().len(), 20);
    assert_eq!(d["truncated"], true);
    assert_eq!(d["sample"][0]["cof_name"], "A00NUHTH");
    assert_eq!(d["sample"][0]["frames_per_dir"], 8);
    assert_eq!(d["sample"][0]["speed"], 200);

    // 8. pal.dat
    let r = parse_ok_json(&replies[7]);
    assert_eq!(r["format"], "pal");
    assert_eq!(r["size_bytes"], 768);
    let d = &r["details"];
    assert_eq!(d["entry_count"], 256);
    assert_eq!(d["sample_colors"][0], "#000000");
    assert_eq!(d["sample_colors"][1], "#112233");
    assert_eq!(d["sample_colors"][2], "#AABBCC");

    // 9. pal.pl2
    let r = parse_ok_json(&replies[8]);
    assert_eq!(r["format"], "pl2");
    assert_eq!(r["size_bytes"], 443_175);
    let d = &r["details"];
    assert_eq!(d["base_palette"]["entry_count"], 256);
    assert_eq!(d["base_palette"]["sample_colors"][1], "#DEADBE");
    assert_eq!(d["colormaps"]["light_levels"], 32);
    assert_eq!(d["colormaps"]["highlight"], 16);
    assert_eq!(d["colormaps"]["saturation"], 1);
    assert_eq!(d["colormaps"]["alpha_blend"], 3);
    assert_eq!(d["colormaps"]["additive_rows"], 256);
    assert_eq!(d["colormaps"]["multiply_rows"], 256);
    assert_eq!(d["colormaps"]["hue_shift"], 128);
    assert_eq!(d["colormaps"]["screen_rows"], 256);
    assert_eq!(d["colormaps"]["screen_ramp"], 1);
    assert_eq!(d["colormaps"]["tints"], 12);

    // 10. TXT
    let r = parse_ok_json(&replies[9]);
    assert_eq!(r["format"], "txt");
    let d = &r["details"];
    assert_eq!(d["row_count"], 2);
    assert_eq!(d["column_count"], 3);
    assert_eq!(d["headers"], json!(["Name", "Id", "Act"]));

    // 11. Unknown binary
    let r = parse_ok_json(&replies[10]);
    assert_eq!(r["format"], "unknown");
    assert_eq!(r["size_bytes"], 48);
    let d = &r["details"];
    assert_eq!(d["size_bytes"], 48);
    assert_eq!(d["first_32_bytes_hex"].as_str().unwrap().len(), 64);
    assert!(
        d["first_32_bytes_hex"]
            .as_str()
            .unwrap()
            .starts_with("00070e15")
    );
    assert_eq!(d["classification"], "binary");

    // 12. Unknown UTF-8
    let r = parse_ok_json(&replies[11]);
    assert_eq!(r["format"], "unknown");
    assert_eq!(r["size_bytes"], unknown_utf8.len());
    assert_eq!(r["details"]["classification"], "utf8");
}

#[test]
fn inspect_from_disk_and_format_override() {
    let tmp = tempfile::tempdir().unwrap();
    let profile = Profile {
        id: "t".into(),
        name: "t".into(),
        game_version: GameVersion::V113c,
        layers: vec![LayerSpec::Saves],
    };

    let pal_path = tmp.path().join("custom_palette.bin");
    std::fs::write(&pal_path, sample_pal_dat_bytes()).unwrap();
    let ds1_path = tmp.path().join("standalone.ds1");
    std::fs::write(&ds1_path, sample_ds1_bytes()).unwrap();

    let replies = run(
        tmp.path(),
        &profile,
        &[
            // Disk file with auto-detection.
            call(1, json!({"path": ds1_path.to_str().unwrap()})),
            // Disk file with unknown extension + explicit format override.
            call(
                2,
                json!({"path": pal_path.to_str().unwrap(), "format": "pal"}),
            ),
            // Disk file with unknown extension and no override -> unknown binary.
            call(3, json!({"path": pal_path.to_str().unwrap()})),
        ],
    );

    let r1 = parse_ok_json(&replies[0]);
    assert_eq!(r1["source"], "disk");
    assert_eq!(r1["format"], "ds1");
    assert_eq!(r1["details"]["width"], 8);

    let r2 = parse_ok_json(&replies[1]);
    assert_eq!(r2["source"], "disk");
    assert_eq!(r2["format"], "pal");
    assert_eq!(r2["details"]["entry_count"], 256);
    assert_eq!(r2["details"]["sample_colors"][1], "#112233");

    let r3 = parse_ok_json(&replies[2]);
    assert_eq!(r3["source"], "disk");
    assert_eq!(r3["format"], "unknown");
    assert_eq!(r3["details"]["classification"], "binary");
}

#[test]
fn inspect_from_standalone_mpq() {
    let tmp = tempfile::tempdir().unwrap();
    let profile = Profile {
        id: "t".into(),
        name: "t".into(),
        game_version: GameVersion::V113c,
        layers: vec![LayerSpec::Saves],
    };

    let txt = b"Code\tDesc\r\nfoo\tBar\r\n";
    let ds1 = sample_ds1_bytes();
    let mpq_bytes = build_stored_mpq(&[
        ("data\\global\\excel\\items.txt", txt),
        ("data\\global\\tiles\\act2\\town\\sample.ds1", &ds1),
    ]);
    let mpq_path = tmp.path().join("patch_test.mpq");
    std::fs::write(&mpq_path, mpq_bytes).unwrap();
    let mpq_str = mpq_path.to_str().unwrap();

    let replies = run(
        tmp.path(),
        &profile,
        &[
            call(
                1,
                json!({"path": "data/global/excel/items.txt", "mpq": mpq_str}),
            ),
            call(
                2,
                json!({"path": "data\\global\\tiles\\act2\\town\\sample.ds1", "mpq": mpq_str}),
            ),
            call(3, json!({"path": "data/missing.txt", "mpq": mpq_str})),
        ],
    );

    let r1 = parse_ok_json(&replies[0]);
    assert_eq!(r1["source"], mpq_str);
    assert_eq!(r1["format"], "txt");
    assert_eq!(r1["details"]["row_count"], 1);
    assert_eq!(r1["details"]["headers"], json!(["Code", "Desc"]));

    let r2 = parse_ok_json(&replies[1]);
    assert_eq!(r2["source"], mpq_str);
    assert_eq!(r2["format"], "ds1");
    assert_eq!(r2["details"]["object_count"], 3);

    let err = assert_error(&replies[2]);
    assert!(err.contains("not found"), "unexpected error: {err}");
}

#[test]
fn inspect_errors_for_missing_invalid_and_corrupt_inputs() {
    let tmp = tempfile::tempdir().unwrap();
    let corrupt_ds1 = tmp.path().join("broken.ds1");
    std::fs::write(&corrupt_ds1, b"not a ds1").unwrap();

    let profile = Profile {
        id: "t".into(),
        name: "t".into(),
        game_version: GameVersion::V113c,
        layers: vec![LayerSpec::Saves],
    };

    let replies = run(
        tmp.path(),
        &profile,
        &[
            // Missing file in overlay and disk.
            call(1, json!({"path": "data/global/tiles/nonexistent.ds1"})),
            // Missing required path argument.
            call(2, json!({})),
            // Invalid format override.
            call(
                3,
                json!({"path": corrupt_ds1.to_str().unwrap(), "format": "bogus"}),
            ),
            // Corrupt DS1 bytes.
            call(4, json!({"path": corrupt_ds1.to_str().unwrap()})),
            // Missing MPQ archive.
            call(
                5,
                json!({
                    "path": "data/global/excel/levels.txt",
                    "mpq": tmp.path().join("nope.mpq").to_str().unwrap()
                }),
            ),
        ],
    );

    let e1 = assert_error(&replies[0]);
    assert!(e1.contains("not found"), "e1: {e1}");

    let e2 = assert_error(&replies[1]);
    assert!(e2.contains("path is required"), "e2: {e2}");

    let e3 = assert_error(&replies[2]);
    assert!(e3.contains("Unknown format"), "e3: {e3}");

    let e4 = assert_error(&replies[3]);
    assert!(e4.contains("parsing DS1"), "e4: {e4}");

    let e5 = assert_error(&replies[4]);
    assert!(e5.contains("opening MPQ"), "e5: {e5}");
}
