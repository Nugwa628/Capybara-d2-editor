//! Integration tests for the `inspect_sprite` and `render_sprite` MCP tools.
#![allow(clippy::unwrap_used, clippy::panic, clippy::expect_used)]

use std::io::Cursor;
use std::path::Path;

use capy_render::RgbaImage;
use d2_assets::mpq::hash_string;
use d2_assets::profile::LayerSpec;
use d2_assets::{GameVersion, Profile};
use d2_formats::IndexedImage;
use d2_formats::cof::{Cof, CofLayer};
use d2_formats::dc6::Dc6;
use d2_formats::dcc::Dcc;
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

fn is_err(r: &Value) -> bool {
    r["result"]["isError"].as_bool().unwrap_or(false)
}

fn decode_base64(s: &str) -> Vec<u8> {
    let mut vals = Vec::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_whitespace() || b == b'=' {
            continue;
        }
        let v = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => panic!("invalid base64 byte {b}"),
        };
        vals.push(u32::from(v));
    }
    let mut out = Vec::new();
    for c in vals.chunks(4) {
        let n = c
            .iter()
            .enumerate()
            .fold(0u32, |acc, (i, v)| acc | (v << (18 - 6 * i as u32)));
        out.push((n >> 16) as u8);
        if c.len() > 2 {
            out.push((n >> 8) as u8);
        }
        if c.len() > 3 {
            out.push(n as u8);
        }
    }
    out
}

/// Builds a 768-byte `pal.dat` (BGR triplets) with known RGB colours for indices 1..=4.
fn make_pal_dat(entries: &[(u8, [u8; 3])]) -> Vec<u8> {
    let mut dat = vec![0u8; 768];
    for &(idx, [r, g, b]) in entries {
        let o = usize::from(idx) * 3;
        dat[o] = b;
        dat[o + 1] = g;
        dat[o + 2] = r;
    }
    dat
}

fn write_asset(root: &Path, rel: &str, bytes: &[u8]) {
    let p = root.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, bytes).unwrap();
}

fn solid_frame(w: u32, h: u32, ox: i32, oy: i32, color_idx: u8) -> IndexedImage {
    let mut img = IndexedImage::new(w, h, ox, oy);
    for (p, a) in img.pixels.iter_mut().zip(img.alpha.iter_mut()) {
        *p = color_idx;
        *a = if color_idx == 0 { 0 } else { 255 };
    }
    img
}

struct AnimEntry<'a> {
    name: &'a str,
    fpd: u32,
    speed: u32,
    triggers: &'a [(usize, u8)],
}

/// Builds a minimal `AnimData.d2` containing one block with the given records.
fn make_animdata(entries: &[AnimEntry<'_>]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&(entries.len() as i32).to_le_bytes());
    for entry in entries {
        let mut rec = [0u8; 160];
        let nb = entry.name.as_bytes();
        let copy_len = nb.len().min(8);
        rec[..copy_len].copy_from_slice(&nb[..copy_len]);
        rec[8..12].copy_from_slice(&entry.fpd.to_le_bytes());
        rec[12..16].copy_from_slice(&entry.speed.to_le_bytes());
        for &(frame, flag) in entry.triggers {
            rec[16 + frame] = flag;
        }
        out.extend_from_slice(&rec);
    }
    out
}

/// Builds a minimal valid v1 uncompressed single-unit MPQ archive in memory.
fn build_minimal_mpq(files: &[(&str, &[u8])]) -> Vec<u8> {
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

    const HASH_TABLE_OFFSET: u32 = 0;
    const HASH_NAME_A: u32 = 1;
    const HASH_NAME_B: u32 = 2;
    const HASH_FILE_KEY: u32 = 3;
    const FLAG_SINGLE_UNIT: u32 = 0x0100_0000;
    const FLAG_EXISTS: u32 = 0x8000_0000;

    let hash_entries = files.len().next_power_of_two().max(4);
    let header_size = 32usize;
    let mut data_section = Vec::new();
    let mut blocks = Vec::with_capacity(files.len());
    let mut hashes = vec![
        (
            0xFFFF_FFFFu32,
            0xFFFF_FFFFu32,
            0xFFFF_FFFFu32,
            0xFFFF_FFFFu32
        );
        hash_entries
    ];

    for (idx, &(name, content)) in files.iter().enumerate() {
        let pos = (header_size + data_section.len()) as u32;
        data_section.extend_from_slice(content);
        let size = content.len() as u32;
        blocks.push((pos, size, size, FLAG_EXISTS | FLAG_SINGLE_UNIT));

        let mask = hash_entries - 1;
        let mut slot = hash_string(name, HASH_TABLE_OFFSET) as usize & mask;
        while hashes[slot].3 != 0xFFFF_FFFF {
            slot = (slot + 1) & mask;
        }
        hashes[slot] = (
            hash_string(name, HASH_NAME_A),
            hash_string(name, HASH_NAME_B),
            0,
            idx as u32,
        );
    }

    let hash_pos = (header_size + data_section.len()) as u32;
    let mut hash_raw = Vec::with_capacity(hash_entries * 16);
    for (a, b, loc, blk) in hashes {
        hash_raw.extend_from_slice(&a.to_le_bytes());
        hash_raw.extend_from_slice(&b.to_le_bytes());
        hash_raw.extend_from_slice(&loc.to_le_bytes());
        hash_raw.extend_from_slice(&blk.to_le_bytes());
    }
    encrypt(&mut hash_raw, hash_string("(hash table)", HASH_FILE_KEY));

    let block_pos = hash_pos + hash_raw.len() as u32;
    let mut block_raw = Vec::with_capacity(blocks.len() * 16);
    for (pos, csize, fsize, flags) in blocks {
        block_raw.extend_from_slice(&pos.to_le_bytes());
        block_raw.extend_from_slice(&csize.to_le_bytes());
        block_raw.extend_from_slice(&fsize.to_le_bytes());
        block_raw.extend_from_slice(&flags.to_le_bytes());
    }
    encrypt(&mut block_raw, hash_string("(block table)", HASH_FILE_KEY));

    let archive_size = block_pos + block_raw.len() as u32;
    let mut out = Vec::with_capacity(archive_size as usize);
    out.extend_from_slice(b"MPQ\x1a");
    out.extend_from_slice(&(header_size as u32).to_le_bytes());
    out.extend_from_slice(&archive_size.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes()); // format_version 0
    out.extend_from_slice(&3u16.to_le_bytes()); // sector_size shift 3 (4096)
    out.extend_from_slice(&hash_pos.to_le_bytes());
    out.extend_from_slice(&block_pos.to_le_bytes());
    out.extend_from_slice(&(hash_entries as u32).to_le_bytes());
    out.extend_from_slice(&(files.len() as u32).to_le_bytes());
    out.extend_from_slice(&data_section);
    out.extend_from_slice(&hash_raw);
    out.extend_from_slice(&block_raw);
    out
}

fn folder_profile(assets: &Path) -> Profile {
    Profile {
        id: "t".into(),
        name: "t".into(),
        game_version: GameVersion::V113c,
        layers: vec![
            LayerSpec::Saves,
            LayerSpec::Folder {
                path: assets.to_path_buf(),
            },
        ],
    }
}

#[test]
fn tools_list_includes_sprite_tools() {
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
    assert!(names.contains(&"inspect_sprite"), "{names:?}");
    assert!(names.contains(&"render_sprite"), "{names:?}");
}

#[test]
fn inspect_and_render_dc6_image_and_file() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let assets = tmp.path().join("assets");

    let act1_pal = make_pal_dat(&[(1, [220, 40, 20]), (2, [30, 180, 90])]);
    let units_pal = make_pal_dat(&[(1, [10, 20, 240]), (2, [250, 210, 0])]);
    write_asset(&assets, "data/global/palette/act1/pal.dat", &act1_pal);
    write_asset(&assets, "data/global/palette/units/pal.dat", &units_pal);

    // 2 directions x 2 frames; frame (0,0) has a transparent pixel at (0,0) and index 1 at (1,0).
    let mut f00 = IndexedImage::new(2, 2, -1, -2);
    f00.pixels = vec![0, 1, 1, 0];
    f00.alpha = vec![0, 255, 255, 0];
    let f01 = solid_frame(3, 2, 0, -1, 2);
    let f10 = solid_frame(2, 3, -2, -3, 1);
    let f11 = solid_frame(4, 4, 1, 0, 2);
    let dc6 = Dc6::from_frames(&[vec![f00, f01], vec![f10, f11]]).unwrap();
    write_asset(
        &assets,
        "data/global/ui/panel/test.dc6",
        &dc6.to_bytes().unwrap(),
    );

    let profile = folder_profile(&assets);
    let replies = run(
        &home,
        &profile,
        &[
            call(
                1,
                "inspect_sprite",
                json!({"path": "data\\global\\ui\\panel\\test.dc6"}),
            ),
            call(
                2,
                "render_sprite",
                json!({"path": "data/global/ui/panel/test.dc6", "direction": 0, "frame": 0}),
            ),
            call(
                3,
                "render_sprite",
                json!({
                    "path": "data/global/ui/panel/test.dc6",
                    "direction": 1,
                    "frame": 1,
                    "palette": "units\\pal.dat",
                    "render": "image"
                }),
            ),
            call(
                4,
                "render_sprite",
                json!({
                    "path": "data/global/ui/panel/test.dc6",
                    "direction": 0,
                    "frame": 1,
                    "render": "file",
                    "name": "test_dc6_frame"
                }),
            ),
            call(
                5,
                "render_sprite",
                json!({
                    "path": "data/global/ui/panel/test.dc6",
                    "render": "file",
                    "name": "../bad"
                }),
            ),
        ],
    );

    // 1. inspect_sprite
    assert!(!is_err(&replies[0]), "{}", text_of(&replies[0]));
    let info: Value = serde_json::from_str(&text_of(&replies[0])).unwrap();
    assert_eq!(info["format"], "dc6");
    assert_eq!(info["version"], 6);
    assert_eq!(info["directions"], 2);
    assert_eq!(info["frames_per_direction"], 2);
    assert_eq!(info["total_frames"], 4);
    assert_eq!(info["frames_truncated"], false);
    assert_eq!(info["frames"].as_array().unwrap().len(), 4);
    assert_eq!(info["frames"][0]["width"], 2);
    assert_eq!(info["frames"][0]["height"], 2);
    assert_eq!(info["frames"][3]["direction"], 1);
    assert_eq!(info["frames"][3]["frame"], 1);
    assert_eq!(info["frames"][3]["width"], 4);

    // 2. render_sprite (default image, act1 palette)
    assert!(!is_err(&replies[1]), "{}", text_of(&replies[1]));
    let content = replies[1]["result"]["content"].as_array().unwrap();
    assert_eq!(content.len(), 2);
    assert_eq!(content[1]["type"], "image");
    assert_eq!(content[1]["mimeType"], "image/png");
    let png_bytes = decode_base64(content[1]["data"].as_str().unwrap());
    let img = RgbaImage::from_png(&png_bytes).unwrap();
    assert_eq!((img.width, img.height), (2, 2));
    assert_eq!(img.get(0, 0), Some([0, 0, 0, 0]), "index 0 is transparent");
    assert_eq!(img.get(1, 0), Some([220, 40, 20, 255]), "act1 index 1");

    // 3. render_sprite with explicit shorthand palette ("units\pal.dat")
    assert!(!is_err(&replies[2]), "{}", text_of(&replies[2]));
    let png_bytes2 = decode_base64(replies[2]["result"]["content"][1]["data"].as_str().unwrap());
    let img2 = RgbaImage::from_png(&png_bytes2).unwrap();
    assert_eq!((img2.width, img2.height), (4, 4));
    assert_eq!(img2.get(0, 0), Some([250, 210, 0, 255]), "units index 2");

    // 4. render_sprite to file
    assert!(!is_err(&replies[3]), "{}", text_of(&replies[3]));
    let out_file = home.join("renders").join("test_dc6_frame.png");
    assert!(out_file.is_file(), "file written to {}", out_file.display());
    let file_img = RgbaImage::from_png(&std::fs::read(&out_file).unwrap()).unwrap();
    assert_eq!((file_img.width, file_img.height), (3, 2));
    assert_eq!(file_img.get(0, 0), Some([30, 180, 90, 255]));

    // 5. invalid file name rejected
    assert!(is_err(&replies[4]));
}

#[test]
fn inspect_dc6_caps_large_frame_list() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let assets = tmp.path().join("assets");

    let frames: Vec<IndexedImage> = (0..80)
        .map(|i| solid_frame(2 + (i % 4), 3 + (i % 3), 0, 0, 1))
        .collect();
    let dc6 = Dc6::from_frames(&[frames]).unwrap();
    write_asset(&assets, "data/global/big.dc6", &dc6.to_bytes().unwrap());

    let replies = run(
        &home,
        &folder_profile(&assets),
        &[call(
            1,
            "inspect_sprite",
            json!({"path": "data/global/big.dc6"}),
        )],
    );
    assert!(!is_err(&replies[0]), "{}", text_of(&replies[0]));
    let info: Value = serde_json::from_str(&text_of(&replies[0])).unwrap();
    assert_eq!(info["total_frames"], 80);
    assert_eq!(info["frames_shown"], 64);
    assert_eq!(info["frames_truncated"], true);
    assert_eq!(info["frames"].as_array().unwrap().len(), 64);
    assert_eq!(info["summary"]["min_width"], 2);
    assert_eq!(info["summary"]["max_width"], 5);
    assert_eq!(info["summary"]["min_height"], 3);
    assert_eq!(info["summary"]["max_height"], 5);
}

#[test]
fn inspect_and_render_dcc() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let assets = tmp.path().join("assets");

    let pal = make_pal_dat(&[(1, [100, 150, 200]), (2, [200, 100, 50])]);
    write_asset(&assets, "data/global/palette/act2/pal.dat", &pal);

    let d0f0 = solid_frame(4, 4, -2, -4, 1);
    let d0f1 = solid_frame(4, 4, -1, -3, 1);
    let d1f0 = solid_frame(6, 5, -3, -5, 2);
    let d1f1 = solid_frame(6, 5, -3, -5, 1);
    let dcc = Dcc::from_frames(&[vec![d0f0, d0f1], vec![d1f0, d1f1]]).unwrap();
    write_asset(
        &assets,
        "data/global/monsters/sk/tr/sample.dcc",
        &dcc.to_bytes().unwrap(),
    );

    let replies = run(
        &home,
        &folder_profile(&assets),
        &[
            call(
                1,
                "inspect_sprite",
                json!({"path": "data\\global\\monsters\\sk\\tr\\sample.dcc"}),
            ),
            call(
                2,
                "render_sprite",
                json!({
                    "path": "data\\global\\monsters\\sk\\tr\\sample.dcc",
                    "direction": 1,
                    "frame": 0,
                    "act": 2
                }),
            ),
        ],
    );

    assert!(!is_err(&replies[0]), "{}", text_of(&replies[0]));
    let info: Value = serde_json::from_str(&text_of(&replies[0])).unwrap();
    assert_eq!(info["format"], "dcc");
    assert_eq!(info["directions"], 2);
    assert_eq!(info["frames_per_direction"], 2);
    let dirs = info["direction_details"].as_array().unwrap();
    assert_eq!(dirs.len(), 2);
    assert_eq!(dirs[0]["bbox"]["x"], -2);
    assert_eq!(dirs[0]["bbox"]["y"], -4);
    assert_eq!(dirs[0]["bbox"]["width"], 5);
    assert_eq!(dirs[0]["bbox"]["height"], 5);
    assert_eq!(dirs[1]["frames"][0]["width"], 6);
    assert_eq!(dirs[1]["frames"][0]["height"], 5);

    assert!(!is_err(&replies[1]), "{}", text_of(&replies[1]));
    let png_bytes = decode_base64(replies[1]["result"]["content"][1]["data"].as_str().unwrap());
    let img = RgbaImage::from_png(&png_bytes).unwrap();
    assert_eq!((img.width, img.height), (6, 5));
    assert_eq!(img.get(0, 0), Some([200, 100, 50, 255]));
}

#[test]
fn inspect_and_render_cof_compositing_and_animdata() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let assets = tmp.path().join("assets");

    // Colour 1 = red (TR), colour 2 = blue (HD).
    let pal = make_pal_dat(&[(1, [255, 0, 0]), (2, [0, 0, 255])]);
    write_asset(&assets, "data/global/palette/act1/pal.dat", &pal);

    // 2 layers (TR = 1, HD = 0), 1 direction, 2 frames.
    // Frame 0 draws TR then HD (so HD is on top in overlap).
    // Frame 1 draws HD then TR (so TR is on top in overlap).
    let cof = Cof {
        directions: 1,
        frames_per_direction: 2,
        layers: vec![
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
                selectable: 1,
                transparent: 0,
                draw_effect: 0,
                weapon_class: *b"HTH\0",
            },
        ],
        keyframes: vec![0, 1],
        layer_order: vec![
            1, 0, // dir 0, frame 0: TR then HD
            0, 1, // dir 0, frame 1: HD then TR
        ],
        missing_bytes: 0,
        header: Cof::object_header(-4, 6, -6, 2, 256),
        trailing: Vec::new(),
    };
    write_asset(
        &assets,
        "data/global/monsters/sk/cof/sknuhth.cof",
        &cof.to_bytes().unwrap(),
    );

    // TR at (0, 0) size 4x4 (red) as DCC.
    let tr_frame = solid_frame(4, 4, 0, 0, 1);
    let tr_dcc = Dcc::from_frames(&[vec![tr_frame.clone(), tr_frame]]).unwrap();
    write_asset(
        &assets,
        "data/global/monsters/sk/tr/sktrlitnuhth.dcc",
        &tr_dcc.to_bytes().unwrap(),
    );

    // HD at (2, 2) size 4x4 (blue) as DC6; overlaps TR on (2..4, 2..4).
    let hd_frame = solid_frame(4, 4, 2, 2, 2);
    let hd_dc6 = Dc6::from_frames(&[vec![hd_frame.clone(), hd_frame]]).unwrap();
    write_asset(
        &assets,
        "data/global/monsters/sk/hd/skhdlitnuhth.dc6",
        &hd_dc6.to_bytes().unwrap(),
    );

    let animdata = make_animdata(&[AnimEntry {
        name: "SKNUHTH",
        fpd: 2,
        speed: 192,
        triggers: &[(1, 1)],
    }]);
    write_asset(&assets, "data/global/animdata.d2", &animdata);

    let replies = run(
        &home,
        &folder_profile(&assets),
        &[
            call(
                1,
                "inspect_sprite",
                json!({"path": "data\\global\\monsters\\sk\\cof\\sknuhth.cof"}),
            ),
            call(
                2,
                "render_sprite",
                json!({
                    "path": "data\\global\\monsters\\sk\\cof\\sknuhth.cof",
                    "direction": 0,
                    "frame": 0
                }),
            ),
            call(
                3,
                "render_sprite",
                json!({
                    "path": "data\\global\\monsters\\sk\\cof\\sknuhth.cof",
                    "direction": 0,
                    "frame": 1
                }),
            ),
        ],
    );

    // 1. COF inspection
    assert!(!is_err(&replies[0]), "{}", text_of(&replies[0]));
    let info: Value = serde_json::from_str(&text_of(&replies[0])).unwrap();
    assert_eq!(info["format"], "cof");
    assert_eq!(info["layers_count"], 2);
    assert_eq!(info["directions"], 1);
    assert_eq!(info["frames_per_direction"], 2);
    assert_eq!(info["speed"], 256);
    assert_eq!(info["bbox"]["x_min"], -4);
    assert_eq!(info["bbox"]["x_max"], 6);
    assert_eq!(info["bbox"]["y_min"], -6);
    assert_eq!(info["bbox"]["y_max"], 2);

    let layers = info["layers"].as_array().unwrap();
    assert_eq!(layers.len(), 2);
    assert_eq!(layers[0]["component_code"], "TR");
    assert_eq!(layers[0]["weapon_class"], "hth");
    assert_eq!(layers[0]["shadow"], true);
    assert_eq!(layers[0]["selectable"], true);
    assert_eq!(layers[0]["blend"], "normal");
    assert_eq!(layers[0]["exists"], true);
    assert!(
        layers[0]["sprite_path"]
            .as_str()
            .unwrap()
            .ends_with("sktrlitnuhth.dcc")
    );
    assert_eq!(layers[1]["component_code"], "HD");
    assert_eq!(layers[1]["exists"], true);
    assert!(
        layers[1]["sprite_path"]
            .as_str()
            .unwrap()
            .ends_with("skhdlitnuhth.dc6")
    );

    assert_eq!(info["animdata"]["cof_name"], "SKNUHTH");
    assert_eq!(info["animdata"]["frames_per_dir"], 2);
    assert_eq!(info["animdata"]["speed"], 192);
    assert_eq!(
        info["animdata"]["triggers"],
        json!([{"frame": 1, "flag": 1}])
    );

    // 2. Frame 0 composite: union box is 6x6 (0..6, 0..6); HD (blue) on top of TR (red) at (2,2).
    assert!(!is_err(&replies[1]), "{}", text_of(&replies[1]));
    let png0 = decode_base64(replies[1]["result"]["content"][1]["data"].as_str().unwrap());
    let img0 = RgbaImage::from_png(&png0).unwrap();
    assert_eq!((img0.width, img0.height), (6, 6));
    assert_eq!(img0.get(0, 0), Some([255, 0, 0, 255]), "TR only");
    assert_eq!(img0.get(5, 5), Some([0, 0, 255, 255]), "HD only");
    assert_eq!(img0.get(5, 0), Some([0, 0, 0, 0]), "transparent corner");
    assert_eq!(
        img0.get(2, 2),
        Some([0, 0, 255, 255]),
        "frame 0: HD drawn after TR"
    );

    // 3. Frame 1 composite: TR (red) drawn after HD (blue) at (2,2).
    assert!(!is_err(&replies[2]), "{}", text_of(&replies[2]));
    let png1 = decode_base64(replies[2]["result"]["content"][1]["data"].as_str().unwrap());
    let img1 = RgbaImage::from_png(&png1).unwrap();
    assert_eq!((img1.width, img1.height), (6, 6));
    assert_eq!(
        img1.get(2, 2),
        Some([255, 0, 0, 255]),
        "frame 1: TR drawn after HD"
    );
}

#[test]
fn out_of_range_and_error_cases() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let assets = tmp.path().join("assets");

    let pal = make_pal_dat(&[(1, [255, 255, 255])]);
    write_asset(&assets, "data/global/palette/act1/pal.dat", &pal);

    let dc6 = Dc6::from_frames(&[vec![solid_frame(2, 2, 0, 0, 1)]]).unwrap();
    write_asset(&assets, "data/global/one.dc6", &dc6.to_bytes().unwrap());

    let dcc = Dcc::from_frames(&[vec![solid_frame(2, 2, 0, 0, 1)]]).unwrap();
    write_asset(&assets, "data/global/one.dcc", &dcc.to_bytes().unwrap());

    let cof = Cof {
        directions: 1,
        frames_per_direction: 1,
        layers: vec![],
        keyframes: vec![0],
        layer_order: vec![],
        missing_bytes: 0,
        header: Cof::object_header(0, 0, 0, 0, 256),
        trailing: Vec::new(),
    };
    write_asset(&assets, "data/global/one.cof", &cof.to_bytes().unwrap());

    let replies = run(
        &home,
        &folder_profile(&assets),
        &[
            call(
                1,
                "render_sprite",
                json!({"path": "data/global/one.dc6", "direction": 1, "frame": 0}),
            ),
            call(
                2,
                "render_sprite",
                json!({"path": "data/global/one.dc6", "direction": 0, "frame": 5}),
            ),
            call(
                3,
                "render_sprite",
                json!({"path": "data/global/one.dcc", "direction": 2, "frame": 0}),
            ),
            call(
                4,
                "render_sprite",
                json!({"path": "data/global/one.dcc", "direction": 0, "frame": 1}),
            ),
            call(
                5,
                "render_sprite",
                json!({"path": "data/global/one.cof", "direction": 1, "frame": 0}),
            ),
            call(
                6,
                "render_sprite",
                json!({"path": "data/global/one.cof", "direction": 0, "frame": 1}),
            ),
            call(
                7,
                "inspect_sprite",
                json!({"path": "data/global/not_a_sprite.txt"}),
            ),
            call(
                8,
                "inspect_sprite",
                json!({"path": "data/global/missing.dc6"}),
            ),
            call(
                9,
                "inspect_sprite",
                json!({"path": "data/global/one.dc6", "mpq": "/nonexistent/archive.mpq"}),
            ),
        ],
    );

    for (i, r) in replies.iter().enumerate() {
        assert!(is_err(r), "call {} should fail: {r}", i + 1);
    }
    assert!(text_of(&replies[0]).contains("direction 1 out of range"));
    assert!(text_of(&replies[1]).contains("frame 5 out of range"));
    assert!(text_of(&replies[2]).contains("direction 2 out of range"));
    assert!(text_of(&replies[3]).contains("frame 1 out of range"));
    assert!(text_of(&replies[4]).contains("direction 1 out of range"));
    assert!(text_of(&replies[5]).contains("frame 1 out of range"));
}

#[test]
fn standalone_disk_and_mpq_sources() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let pal = make_pal_dat(&[(1, [42, 128, 210])]);
    let dc6 = Dc6::from_frames(&[vec![solid_frame(3, 3, 0, 0, 1)]]).unwrap();
    let dc6_bytes = dc6.to_bytes().unwrap();

    // 1. Standalone file on disk (outside profile layers) + disk palette.
    let disk_dc6 = tmp.path().join("loose_sprite.dc6");
    let disk_pal = tmp.path().join("loose_pal.dat");
    std::fs::write(&disk_dc6, &dc6_bytes).unwrap();
    std::fs::write(&disk_pal, &pal).unwrap();

    // 2. Standalone MPQ archive with both sprite and act1 palette.
    let mpq_path = tmp.path().join("standalone.mpq");
    let mpq_bytes = build_minimal_mpq(&[
        ("data\\global\\ui\\cursor.dc6", &dc6_bytes),
        ("data\\global\\palette\\act1\\pal.dat", &pal),
    ]);
    std::fs::write(&mpq_path, &mpq_bytes).unwrap();

    // Empty profile (no assets in overlay at all).
    let empty_profile = Profile {
        id: "empty".into(),
        name: "empty".into(),
        game_version: GameVersion::V113c,
        layers: vec![LayerSpec::Saves],
    };

    let replies = run(
        &home,
        &empty_profile,
        &[
            call(
                1,
                "inspect_sprite",
                json!({"path": disk_dc6.to_string_lossy()}),
            ),
            call(
                2,
                "render_sprite",
                json!({
                    "path": disk_dc6.to_string_lossy(),
                    "palette": disk_pal.to_string_lossy()
                }),
            ),
            call(
                3,
                "inspect_sprite",
                json!({
                    "path": "data\\global\\ui\\cursor.dc6",
                    "mpq": mpq_path.to_string_lossy()
                }),
            ),
            call(
                4,
                "render_sprite",
                json!({
                    "path": "data\\global\\ui\\cursor.dc6",
                    "mpq": mpq_path.to_string_lossy()
                }),
            ),
        ],
    );

    for (i, r) in replies.iter().enumerate() {
        assert!(!is_err(r), "call {}: {}", i + 1, text_of(r));
    }

    let disk_info: Value = serde_json::from_str(&text_of(&replies[0])).unwrap();
    assert_eq!(disk_info["format"], "dc6");
    assert_eq!(disk_info["total_frames"], 1);

    let disk_png = decode_base64(replies[1]["result"]["content"][1]["data"].as_str().unwrap());
    let disk_img = RgbaImage::from_png(&disk_png).unwrap();
    assert_eq!((disk_img.width, disk_img.height), (3, 3));
    assert_eq!(disk_img.get(1, 1), Some([42, 128, 210, 255]));

    let mpq_info: Value = serde_json::from_str(&text_of(&replies[2])).unwrap();
    assert_eq!(mpq_info["format"], "dc6");
    assert_eq!(mpq_info["total_frames"], 1);

    let mpq_png = decode_base64(replies[3]["result"]["content"][1]["data"].as_str().unwrap());
    let mpq_img = RgbaImage::from_png(&mpq_png).unwrap();
    assert_eq!((mpq_img.width, mpq_img.height), (3, 3));
    assert_eq!(mpq_img.get(1, 1), Some([42, 128, 210, 255]));
}
