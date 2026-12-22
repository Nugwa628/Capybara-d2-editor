//! `mpq` and the `mpq_*` MCP tools on synthetic archives (the writer of
//! d2-assets' tests), so no game install is needed.
#![allow(clippy::unwrap_used, clippy::panic, clippy::expect_used)]

#[path = "../../d2-assets/tests/common/mod.rs"]
mod writer;

use std::ffi::OsString;
use std::io::Cursor;
use std::path::{Path, PathBuf};

use d2_assets::profile::LayerSpec;
use d2_assets::{GameVersion, Profile};
use serde_json::{Value, json};
use writer::{Builder, FileSpec, Pack};

const SKILLS: &str = "data\\global\\excel\\skills.txt";
const LEVELS: &str = "data\\global\\excel\\levels.txt";
const BLOB: &str = "data\\global\\blob.bin";
const LATIN: &str = "data\\global\\latin.txt";
const UNI: &str = "data\\global\\uni.txt";
const MODONLY: &str = "data\\global\\modonly.txt";

/// 1200 CRLF rows, several sectors long.
fn skills() -> Vec<u8> {
    let mut text = String::from("skill\tid\r\n");
    for i in 1..1200 {
        text.push_str(&format!("skill{i}\t{i}\r\n"));
    }
    text.into_bytes()
}

fn blob() -> Vec<u8> {
    (0..=255).collect()
}

fn archive(files: Vec<FileSpec>, listfile: bool) -> Vec<u8> {
    let names: Vec<String> = files.iter().map(|f| f.name.clone()).collect();
    let mut builder = Builder::new();
    for file in files {
        builder = builder.file(file);
    }
    if listfile {
        // One entry names a file the archive lacks.
        let text = format!("{}\r\ndata\\gone.txt\r\n", names.join("\r\n"));
        builder = builder.file(FileSpec::new("(listfile)", text.as_bytes()));
    }
    builder.build()
}

/// `game\top.mpq` over `game\base.mpq`, `game\bare.mpq` without a listfile,
/// a `mod\` folder layer and a `capybara\` home with profile `t`.
struct Setup {
    dir: tempfile::TempDir,
    profile: Profile,
}

impl Setup {
    fn new() -> Setup {
        let dir = tempfile::tempdir().unwrap();
        let game = dir.path().join("game");
        let modded = dir.path().join("mod");
        std::fs::create_dir_all(&game).unwrap();
        std::fs::create_dir_all(modded.join("data").join("global")).unwrap();
        std::fs::write(
            modded.join("data").join("global").join("modonly.txt"),
            b"mod file",
        )
        .unwrap();
        writer::write_temp(
            &game,
            "top.mpq",
            &archive(
                vec![
                    FileSpec::new(SKILLS, &skills()).pack(Pack::Zlib),
                    FileSpec::new(BLOB, &blob()),
                    FileSpec::new(LATIN, b"caf\xe9\n"),
                    FileSpec::new(UNI, "h\u{e9}llo \u{20ac}\nsecond\n".as_bytes()),
                ],
                true,
            ),
        );
        writer::write_temp(
            &game,
            "base.mpq",
            &archive(
                vec![
                    FileSpec::new(SKILLS, b"old skills\n"),
                    FileSpec::new(LEVELS, b"Name\tId\nNull\t0\n"),
                ],
                true,
            ),
        );
        writer::write_temp(
            &game,
            "bare.mpq",
            &archive(vec![FileSpec::new(LEVELS, b"bare")], false),
        );
        let mpq = |name: &str| LayerSpec::Mpq {
            path: game.join(name),
            optional: false,
        };
        let profile = Profile {
            id: "t".into(),
            name: "Test".into(),
            game_version: GameVersion::V113c,
            layers: vec![
                LayerSpec::Saves,
                LayerSpec::Folder { path: modded },
                mpq("top.mpq"),
                mpq("base.mpq"),
            ],
        };
        let profiles = dir.path().join("capybara").join("profiles");
        std::fs::create_dir_all(&profiles).unwrap();
        std::fs::write(profiles.join("t.toml"), profile.to_toml()).unwrap();
        Setup { dir, profile }
    }

    fn path(&self, relative: &str) -> PathBuf {
        let mut path = self.dir.path().to_path_buf();
        path.extend(relative.split('/'));
        path
    }

    fn arg(&self, relative: &str) -> String {
        self.path(relative).to_str().unwrap().to_owned()
    }

    fn home(&self) -> PathBuf {
        self.path("capybara")
    }
}

fn run_in(root: &Path, args: &[&str]) -> (u8, Vec<u8>, String) {
    let args: Vec<OsString> = args.iter().map(OsString::from).collect();
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let code = capy_cli::run_in(&args, root.to_path_buf(), &mut out, &mut err).expect("a CLI verb");
    (code, out, String::from_utf8_lossy(&err).into_owned())
}

/// Runs a verb that must succeed; its stdout as text.
fn ok(s: &Setup, args: &[&str]) -> String {
    let (code, out, err) = run_in(&s.home(), args);
    assert_eq!(code, 0, "{args:?}: {err}");
    String::from_utf8(out).unwrap()
}

/// Runs a verb that must fail at run time with nothing on stdout; its stderr.
fn fails(s: &Setup, args: &[&str]) -> String {
    let (code, out, err) = run_in(&s.home(), args);
    assert_eq!(code, 1, "{args:?}: {err}");
    assert!(out.is_empty(), "{args:?}");
    assert!(err.contains("error: "), "{args:?}: {err}");
    err
}

#[test]
fn standalone_verbs_leave_the_capybara_folder_alone() {
    let s = Setup::new();
    let root = s.path("nowhere/capybara");
    let top = s.arg("game/top.mpq");
    for args in [
        &["mpq", "info", "--mpq", &top][..],
        &["mpq", "list", "--mpq", &top],
        &["mpq", "stat", BLOB, "--mpq", &top],
        &["mpq", "read", BLOB, "--mpq", &top],
    ] {
        let (code, _, err) = run_in(&root, args);
        assert_eq!(code, 0, "{args:?}: {err}");
    }
    assert!(!s.path("nowhere").exists());
}

#[test]
fn info_describes_an_archive_or_the_layers() {
    let s = Setup::new();
    let top = s.arg("game/top.mpq");
    let out = ok(&s, &["mpq", "info", "--mpq", &top]);
    let size = std::fs::metadata(&top).unwrap().len();
    for line in [
        format!("archive: {top}"),
        "header: format version 0 (MPQ v1), at offset 0x0, 4096-byte sectors".to_owned(),
        "files: 5".to_owned(),
        "hash table: 16 entries".to_owned(),
        "block table: 5 entries".to_owned(),
        format!("archive size: {size} bytes"),
        "(listfile): present, 5 entries".to_owned(),
    ] {
        assert!(out.lines().any(|l| l == line), "{line:?} not in:\n{out}");
    }
    let out = ok(&s, &["mpq", "info", "--mpq", &s.arg("game/bare.mpq")]);
    assert!(out.contains("(listfile): absent"), "{out}");

    let out = ok(&s, &["mpq", "info", "--profile", "t"]);
    let rows: Vec<Vec<&str>> = out.lines().map(|l| l.split('\t').collect()).collect();
    let summary: Vec<(&str, &str)> = rows.iter().map(|r| (r[0], r[2])).collect();
    assert_eq!(
        summary,
        [("0", "folder"), ("1", "folder"), ("2", "mpq"), ("3", "mpq")],
        "{out}"
    );
    assert_eq!(rows[0][1], "saves\\t");
    assert_eq!(rows[2][1], "top.mpq");
    assert_eq!(rows[2][3], top);
}

#[test]
fn list_is_sorted_filtered_and_limited() {
    let s = Setup::new();
    let top = s.arg("game/top.mpq");
    let out = ok(&s, &["mpq", "list", "--mpq", &top]);
    // The listfile's missing entry and the listfile itself are left out.
    let mut expected = [BLOB, SKILLS, LATIN, UNI];
    expected.sort_unstable();
    assert_eq!(out.lines().collect::<Vec<_>>(), expected);
    let out = ok(
        &s,
        &["mpq", "list", "--mpq", &top, "--filter", "Global/EXCEL"],
    );
    assert_eq!(out, format!("{SKILLS}\n"));
    let (code, out, err) = run_in(&s.home(), &["mpq", "list", "--mpq", &top, "--limit", "2"]);
    assert_eq!(code, 0);
    assert_eq!(String::from_utf8(out).unwrap().lines().count(), 2);
    assert!(err.contains("note: showing 2 of 4 files"), "{err}");

    let bare = s.arg("game/bare.mpq");
    let (code, out, err) = run_in(&s.home(), &["mpq", "list", "--mpq", &bare]);
    assert_eq!(code, 0, "{err}");
    assert!(out.is_empty());
    assert!(
        err.contains("no (listfile)") && err.contains("exact"),
        "{err}"
    );

    let out = ok(&s, &["mpq", "list", "--profile", "t"]);
    let names: Vec<&str> = out.lines().collect();
    let mut sorted = names.clone();
    sorted.sort_unstable();
    assert_eq!(names, sorted);
    for name in [SKILLS, LEVELS, BLOB, MODONLY] {
        assert!(names.contains(&name), "{name}: {out}");
    }
}

#[test]
fn stat_reports_compression_and_layers() {
    let s = Setup::new();
    let top = s.arg("game/top.mpq");
    let out = ok(&s, &["mpq", "stat", SKILLS, "--mpq", &top]);
    let size = skills().len();
    assert!(out.contains(&format!("\nsize: {size} bytes\n")), "{out}");
    assert!(out.contains("compression mask: 0x02 (zlib)"), "{out}");
    let stored: usize = out
        .lines()
        .find_map(|l| l.strip_prefix("compressed size: "))
        .and_then(|l| l.strip_suffix(" bytes"))
        .unwrap()
        .parse()
        .unwrap();
    assert!(stored > 0 && stored < size, "{out}");

    let out = ok(&s, &["mpq", "stat", BLOB, "--mpq", &top]);
    assert!(out.contains("compressed size: 256 bytes"), "{out}");
    assert!(out.contains("compression mask: none"), "{out}");

    let out = ok(&s, &["mpq", "stat", SKILLS, "--profile", "t"]);
    assert!(out.contains("winning: layer 2 (top.mpq)"), "{out}");
    assert!(
        out.contains("found in: layer 2 (top.mpq), layer 3 (base.mpq)"),
        "{out}"
    );
    assert!(out.contains(&format!("size: {size} bytes")), "{out}");

    let err = fails(&s, &["mpq", "stat", "data\\nope", "--mpq", &top]);
    assert!(err.contains("data\\nope: not found"), "{err}");
    fails(&s, &["mpq", "stat", "data\\nope", "--profile", "t"]);
}

#[test]
fn read_writes_only_the_bytes() {
    let s = Setup::new();
    let top = s.arg("game/top.mpq");
    let (code, out, err) = run_in(&s.home(), &["mpq", "read", BLOB, "--mpq", &top]);
    assert_eq!((code, out), (0, blob()), "{err}");
    let shouted = "DATA/Global/Excel/SKILLS.TXT";
    let (_, out, _) = run_in(&s.home(), &["mpq", "read", shouted, "--profile", "t"]);
    assert_eq!(out, skills());
    for layer in ["base.mpq", "BASE.MPQ", "3"] {
        let args = ["mpq", "read", SKILLS, "--profile", "t", "--layer", layer];
        assert_eq!(ok(&s, &args), "old skills\n", "{layer}");
    }
    // A file of an archive without a listfile is read by its path.
    let bare = s.arg("game/bare.mpq");
    assert_eq!(ok(&s, &["mpq", "read", LEVELS, "--mpq", &bare]), "bare");

    fails(&s, &["mpq", "read", "data\\nope", "--mpq", &top]);
    fails(&s, &["mpq", "read", "..\\..\\secret", "--profile", "t"]);
    let err = fails(
        &s,
        &["mpq", "read", SKILLS, "--profile", "t", "--layer", "9"],
    );
    assert!(err.contains("no layer") && err.contains("top.mpq"), "{err}");
    let err = fails(&s, &["mpq", "read", BLOB, "--profile", "t", "--layer", "3"]);
    assert!(err.contains("not found in layer 3 (base.mpq)"), "{err}");
    let err = fails(&s, &["mpq", "read", BLOB, "--mpq", &s.arg("game/no.mpq")]);
    assert!(err.contains("no.mpq"), "{err}");
    let junk = s.arg("junk.mpq");
    std::fs::write(&junk, b"not an archive").unwrap();
    fails(&s, &["mpq", "info", "--mpq", &junk]);
}

#[test]
fn extract_writes_outside_the_game_only() {
    let s = Setup::new();
    let top = s.arg("game/top.mpq");
    let out = s.arg("out/deep/er/blob.bin");
    let said = ok(&s, &["mpq", "extract", BLOB, "--mpq", &top, "--out", &out]);
    assert_eq!(
        said,
        format!("extracted {BLOB} (256 bytes) from {top} to {out}\n")
    );
    assert_eq!(std::fs::read(&out).unwrap(), blob());

    let out = s.arg("out/old.txt");
    let said = ok(
        &s,
        &[
            "mpq",
            "extract",
            SKILLS,
            "--profile",
            "t",
            "--layer",
            "3",
            "--out",
            &out,
        ],
    );
    assert!(said.contains("from layer 3 (base.mpq)"), "{said}");
    assert_eq!(std::fs::read(&out).unwrap(), b"old skills\n");

    let before = std::fs::read(&top).unwrap();
    let err = fails(&s, &["mpq", "extract", BLOB, "--mpq", &top, "--out", &top]);
    assert!(err.contains("over the archive"), "{err}");
    for target in [
        "game/top.mpq",
        "game/new/file.bin",
        "mod/file.bin",
        "capybara/saves/t/data/file.bin",
        "out/not-there/../../game/sneaky.bin",
    ] {
        let target = s.arg(target);
        let args = ["mpq", "extract", BLOB, "--profile", "t", "--out", &target];
        let err = fails(&s, &args);
        assert!(err.contains("refusing to write"), "{target}: {err}");
    }
    assert_eq!(std::fs::read(&top).unwrap(), before);
    for absent in [
        "game/new",
        "game/sneaky.bin",
        "mod/file.bin",
        "capybara/saves",
    ] {
        assert!(!s.path(absent).exists(), "{absent}");
    }
}

#[cfg(unix)]
#[test]
fn extract_follows_links_into_the_game() {
    let s = Setup::new();
    let link = s.path("elsewhere");
    std::os::unix::fs::symlink(s.path("game"), &link).unwrap();
    std::os::unix::fs::symlink(s.path("game/later.bin"), s.path("dangling")).unwrap();
    for target in ["elsewhere/x.bin", "elsewhere/top.mpq", "dangling"] {
        let target = s.arg(target);
        fails(
            &s,
            &["mpq", "extract", BLOB, "--profile", "t", "--out", &target],
        );
    }
    assert!(!s.path("game/x.bin").exists());
    assert!(!s.path("game/later.bin").exists());
}

// ------------------------------------------------------------------ MCP

fn request(method: &str, params: Value) -> Value {
    json!({"jsonrpc":"2.0","id":1,"method":method,"params":params})
}

fn call(name: &str, args: Value) -> Value {
    request("tools/call", json!({"name":name,"arguments":args}))
}

fn input(calls: &[Value]) -> Cursor<String> {
    Cursor::new(calls.iter().map(|c| format!("{c}\n")).collect())
}

fn replies(out: Vec<u8>) -> Vec<Value> {
    String::from_utf8(out)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

fn standalone(mpq: Option<PathBuf>, calls: &[Value]) -> Vec<Value> {
    let mut out = Vec::new();
    capy_cli::mcp::serve_mpq(mpq, &mut input(calls), &mut out).unwrap();
    replies(out)
}

fn with_profile(s: &Setup, calls: &[Value]) -> Vec<Value> {
    let mut out = Vec::new();
    capy_cli::mcp::serve(s.home(), s.profile.clone(), &mut input(calls), &mut out).unwrap();
    replies(out)
}

fn text_of(reply: &Value) -> &str {
    reply["result"]["content"][0]["text"].as_str().unwrap_or("")
}

fn good(reply: &Value) -> &str {
    assert!(reply["result"]["isError"].is_null(), "{reply}");
    text_of(reply)
}

fn bad(reply: &Value) -> &str {
    assert_eq!(reply["result"]["isError"], true, "{reply}");
    text_of(reply)
}

/// An `mpq_read` result as its header line and content.
fn parts(reply: &Value) -> (&str, &str) {
    good(reply).split_once('\n').unwrap()
}

fn tool_names(reply: &Value) -> Vec<String> {
    reply["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap().to_owned())
        .collect()
}

const MPQ_TOOLS: [&str; 5] = [
    "mpq_info",
    "mpq_list",
    "mpq_stat",
    "mpq_read",
    "mpq_extract",
];

#[test]
fn mcp_without_a_profile_serves_the_mpq_tools() {
    let s = Setup::new();
    let top = s.arg("game/top.mpq");
    let r = standalone(
        None,
        &[
            request("initialize", json!({})),
            request("tools/list", json!({})),
            call("open_map", json!({"path":"x.ds1"})),
            call("create_tile", json!({})),
            call("nope", json!({})),
            call("mpq_info", json!({})),
            call("mpq_info", json!({"mpq": top})),
            call("mpq_read", json!({"path": BLOB})),
            call("mpq_read", json!({"path": UNI, "mpq": top, "layer": 1})),
            call("mpq_info", json!({"mpq": 5})),
        ],
    );
    let instructions = r[0]["result"]["instructions"].as_str().unwrap();
    assert!(
        instructions.contains("mpq_read") && instructions.contains("mcp --profile"),
        "{instructions}"
    );
    assert_eq!(tool_names(&r[1]), MPQ_TOOLS);
    for reply in &r[2..4] {
        assert!(bad(reply).contains("mcp --profile"), "{reply}");
    }
    assert!(bad(&r[4]).contains("Unknown tool"));
    assert!(bad(&r[5]).contains("mpq is required"));
    assert!(good(&r[6]).contains("files: 5"));
    assert!(bad(&r[7]).contains("mpq is required"));
    assert!(bad(&r[8]).contains("layer applies"));
    assert!(bad(&r[9]).contains("non-empty string"));
}

#[test]
fn mcp_with_an_archive_lists_and_stats() {
    let s = Setup::new();
    let r = standalone(
        Some(s.path("game/top.mpq")),
        &[
            call("mpq_list", json!({})),
            call("mpq_list", json!({"limit": 2})),
            call("mpq_list", json!({"limit": 2, "offset": 2})),
            call("mpq_list", json!({"filter": "EXCEL/"})),
            call("mpq_list", json!({"offset": 99})),
            call("mpq_list", json!({"mpq": s.arg("game/bare.mpq")})),
            call("mpq_stat", json!({"path": SKILLS})),
            call("mpq_stat", json!({"path": "data\\nope"})),
            call("mpq_list", json!({"limit": 0})),
        ],
    );
    assert!(good(&r[0]).starts_with("4 matching files\n"), "{}", r[0]);
    let first = good(&r[1]);
    assert!(
        first.starts_with("4 matching files (showing 2 from offset 0; continue with offset=2)"),
        "{first}"
    );
    let second = good(&r[2]);
    assert!(
        second.starts_with("4 matching files (showing 2 from offset 2)"),
        "{second}"
    );
    let paged: Vec<&str> = first
        .lines()
        .skip(1)
        .chain(second.lines().skip(1))
        .collect();
    assert_eq!(paged, good(&r[0]).lines().skip(1).collect::<Vec<_>>());
    assert_eq!(good(&r[3]), format!("1 matching files\n{SKILLS}"));
    assert_eq!(good(&r[4]), "4 matching files (showing 0 from offset 4)");
    assert!(good(&r[5]).contains("no (listfile)"), "{}", r[5]);
    let stat = good(&r[6]);
    assert!(
        stat.starts_with("exists: yes\n") && stat.contains("0x02 (zlib)"),
        "{stat}"
    );
    assert_eq!(good(&r[7]), "exists: no\npath: data\\nope");
    assert!(bad(&r[8]).contains("at least 1"));
}

#[test]
fn mpq_read_encodes_and_slices() {
    let s = Setup::new();
    let r = standalone(
        Some(s.path("game/top.mpq")),
        &[
            call("mpq_read", json!({"path": SKILLS})),
            call("mpq_read", json!({"path": SKILLS, "max_lines": 2})),
            call(
                "mpq_read",
                json!({"path": SKILLS, "line_offset": 1198, "max_lines": 5}),
            ),
            call("mpq_read", json!({"path": SKILLS, "line_offset": 5000})),
            call("mpq_read", json!({"path": BLOB})),
            call(
                "mpq_read",
                json!({"path": BLOB, "encoding": "hex", "offset": 64, "length": 20}),
            ),
            call("mpq_read", json!({"path": LATIN})),
            call("mpq_read", json!({"path": LATIN, "encoding": "utf8"})),
            call("mpq_read", json!({"path": UNI, "encoding": "base64"})),
            // `length` ends inside the two-byte e-acute.
            call("mpq_read", json!({"path": UNI, "length": 2})),
            call("mpq_read", json!({"path": UNI, "offset": 1, "length": 1})),
            call("mpq_read", json!({"path": BLOB, "max_lines": 3})),
            call("mpq_read", json!({"path": BLOB, "encoding": "rot13"})),
            call("mpq_read", json!({"path": BLOB, "offset": -1})),
            call("mpq_read", json!({"path": "data\\nope"})),
            call("mpq_read", json!({"path": BLOB, "offset": 1000})),
        ],
    );
    let all = String::from_utf8(skills()).unwrap();
    let size = all.len();

    let (header, body) = parts(&r[0]);
    assert!(header.contains(&format!("size: {size} bytes")), "{header}");
    assert!(header.contains("encoding: text"), "{header}");
    assert!(
        header.contains("500 lines from line_offset 0 of 1200"),
        "{header}"
    );
    assert!(
        header.ends_with("truncated: yes, continue with line_offset=500"),
        "{header}"
    );
    assert_eq!(
        body,
        all.split_inclusive('\n').take(500).collect::<String>()
    );

    assert_eq!(parts(&r[1]).1, "skill\tid\r\nskill1\t1\r\n");

    let (header, body) = parts(&r[2]);
    assert_eq!(body, "skill1198\t1198\r\nskill1199\t1199\r\n");
    assert!(header.ends_with("truncated: no"), "{header}");

    let (header, body) = parts(&r[3]);
    assert!(body.is_empty() && header.contains(" 0 lines"), "{header}");

    let (header, body) = parts(&r[4]);
    assert!(header.contains("encoding: base64"), "{header}");
    assert!(header.ends_with("truncated: no"), "{header}");
    assert!(body.starts_with("AAECAwQF") && body.len() == 344, "{body}");

    let (header, body) = parts(&r[5]);
    assert!(header.contains("encoding: hex | bytes 64..84"), "{header}");
    assert!(header.ends_with("continue with offset=84"), "{header}");
    assert_eq!(
        body,
        "00000040  40 41 42 43 44 45 46 47 48 49 4a 4b 4c 4d 4e 4f  |@ABCDEFGHIJKLMNO|\n\
         00000050  50 51 52 53                                      |PQRS|\n"
    );

    let (header, body) = parts(&r[6]);
    assert!(header.contains("encoding=text reads it"), "{header}");
    assert_eq!(body, "Y2Fm6Qo=");
    assert_eq!(parts(&r[7]).1, "caf\u{fffd}\n");
    assert_eq!(parts(&r[8]).1, "aMOpbGxvIOKCrApzZWNvbmQK");

    let (header, body) = parts(&r[9]);
    assert_eq!(body, "h");
    assert!(header.ends_with("continue with offset=1"), "{header}");
    // A window shorter than the character returns it whole.
    let (header, body) = parts(&r[10]);
    assert_eq!(body, "\u{e9}");
    assert!(header.contains("bytes 1..3"), "{header}");

    assert!(bad(&r[11]).contains("apply to text"));
    assert!(bad(&r[12]).contains("rot13"));
    assert!(bad(&r[13]).contains("offset must be"));
    assert!(bad(&r[14]).contains("not found"));
    let (header, body) = parts(&r[15]);
    assert!(
        body.is_empty() && header.contains("bytes 256..256"),
        "{header}"
    );
}

/// Following the continuation hints returns the whole file.
#[test]
fn mpq_read_continuations_cover_the_file() {
    let s = Setup::new();
    let top = s.path("game/top.mpq");
    for start in [
        json!({"path": SKILLS, "max_lines": 500}),
        json!({"path": SKILLS, "length": 1000}),
    ] {
        let mut args = start.clone();
        let mut got = String::new();
        for _ in 0..100 {
            let r = standalone(Some(top.clone()), &[call("mpq_read", args.clone())]);
            let (header, body) = parts(&r[0]);
            got.push_str(body);
            let Some((_, next)) = header.split_once("continue with ") else {
                break;
            };
            let (key, value) = next.split_once('=').unwrap();
            if key == "offset" {
                args = start.clone();
            }
            args[key] = json!(value.parse::<u64>().unwrap());
        }
        assert_eq!(got.into_bytes(), skills(), "{start}");
    }
}

/// Bytes that are not UTF-8 are all returned, however the reads are cut.
#[test]
fn mpq_read_skips_no_byte_of_non_utf8_text() {
    let dir = tempfile::tempdir().unwrap();
    let data: &[u8] = b"a\x80\x80\x80\x80\x80\x80z\xffc";
    let file = FileSpec::new(LATIN, data);
    let path = writer::write_temp(dir.path(), "odd.mpq", &archive(vec![file], false));
    let mut offset = 0;
    let mut got = String::new();
    while offset < data.len() {
        let args = json!({"path": LATIN, "encoding": "text", "offset": offset, "length": 4});
        let r = standalone(Some(path.clone()), &[call("mpq_read", args)]);
        let (header, body) = parts(&r[0]);
        got.push_str(body);
        offset = match header.split_once("continue with offset=") {
            Some((_, next)) => next.parse().unwrap(),
            None => data.len(),
        };
    }
    assert_eq!(got, String::from_utf8_lossy(data));
}

#[test]
fn a_changed_archive_is_read_again() {
    let s = Setup::new();
    let bare = s.path("game/bare.mpq");
    let mut out = Vec::new();
    // Replace the archive between two calls of one server.
    struct Swap<'a> {
        lines: Vec<String>,
        next: usize,
        path: &'a Path,
    }
    impl std::io::Read for Swap<'_> {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let Some(line) = self.lines.get(self.next) else {
                return Ok(0);
            };
            if self.next == 1 {
                let new = archive(vec![FileSpec::new(LEVELS, b"replaced contents")], false);
                std::fs::write(self.path, new)?;
            }
            self.next += 1;
            buf[..line.len()].copy_from_slice(line.as_bytes());
            Ok(line.len())
        }
    }
    let line = format!("{}\n", call("mpq_read", json!({"path": LEVELS})));
    let swap = Swap {
        lines: vec![line.clone(), line],
        next: 0,
        path: &bare,
    };
    // Every `read` hands over one line, so the swap falls between the calls.
    let mut input = std::io::BufReader::with_capacity(8192, swap);
    capy_cli::mcp::serve_mpq(Some(bare.clone()), &mut input, &mut out).unwrap();
    let r = replies(out);
    assert_eq!(parts(&r[0]).1, "bare");
    assert_eq!(parts(&r[1]).1, "replaced contents");
}

#[test]
fn mcp_with_an_archive_extracts_but_not_over_it() {
    let s = Setup::new();
    let top = s.arg("game/top.mpq");
    let out = s.arg("out/a/blob.bin");
    let before = std::fs::read(&top).unwrap();
    let r = standalone(
        Some(s.path("game/top.mpq")),
        &[
            call("mpq_extract", json!({"path": BLOB, "out": out})),
            call("mpq_extract", json!({"path": BLOB, "out": top})),
            call("mpq_extract", json!({"path": BLOB})),
        ],
    );
    assert!(good(&r[0]).starts_with("extracted data\\global\\blob.bin (256 bytes)"));
    assert_eq!(std::fs::read(&out).unwrap(), blob());
    assert!(bad(&r[1]).contains("over the archive"));
    assert!(bad(&r[2]).contains("out is required"));
    assert_eq!(std::fs::read(&top).unwrap(), before);
}

#[test]
fn a_default_archive_that_does_not_open_stops_the_server() {
    let s = Setup::new();
    let missing = s.path("game/no.mpq");
    let mut out = Vec::new();
    let e = capy_cli::mcp::serve_mpq(Some(missing), &mut input(&[]), &mut out).unwrap_err();
    assert!(e.to_string().contains("no.mpq"), "{e}");
    let err = fails(&s, &["mcp", "--mpq", &s.arg("game/no.mpq")]);
    assert!(err.contains("no.mpq"), "{err}");
}

#[test]
fn mcp_with_a_profile_reads_its_layers() {
    let s = Setup::new();
    let out = s.arg("out/mod.txt");
    let r = with_profile(
        &s,
        &[
            request("tools/list", json!({})),
            request("initialize", json!({})),
            call("mpq_info", json!({})),
            call("mpq_list", json!({"filter": ".txt"})),
            call("mpq_stat", json!({"path": SKILLS})),
            call("mpq_read", json!({"path": SKILLS, "layer": "base.mpq"})),
            call("mpq_read", json!({"path": SKILLS, "layer": 3})),
            call("mpq_read", json!({"path": MODONLY})),
            call(
                "mpq_read",
                json!({"path": LEVELS, "mpq": s.arg("game/bare.mpq")}),
            ),
            call("mpq_extract", json!({"path": MODONLY, "out": out})),
            call(
                "mpq_extract",
                json!({"path": MODONLY, "out": s.arg("game/x.txt")}),
            ),
            call(
                "mpq_extract",
                json!({"path": LEVELS, "mpq": s.arg("game/bare.mpq"), "out": s.arg("mod/x.txt")}),
            ),
            call("list_maps", json!({})),
        ],
    );
    let names = tool_names(&r[0]);
    for name in MPQ_TOOLS.iter().chain(&["open_map", "save_map"]) {
        assert!(names.iter().any(|n| n == name), "{name}");
    }
    let instructions = r[1]["result"]["instructions"].as_str().unwrap();
    assert!(
        instructions.contains("open_map") && instructions.contains("mpq_read"),
        "{instructions}"
    );
    let info = good(&r[2]);
    assert!(
        info.starts_with("profile t (Test)") && info.contains("top.mpq"),
        "{info}"
    );
    let list = good(&r[3]);
    for name in [SKILLS, LEVELS, MODONLY] {
        assert!(list.lines().any(|l| l == name), "{name}: {list}");
    }
    assert!(good(&r[4]).contains("winning: layer 2 (top.mpq)"));
    for reply in &r[5..7] {
        let (header, body) = parts(reply);
        assert_eq!(body, "old skills\n");
        assert!(header.contains("source: layer 3 (base.mpq)"), "{header}");
    }
    assert_eq!(parts(&r[7]).1, "mod file");
    assert_eq!(parts(&r[8]).1, "bare");
    assert!(good(&r[9]).contains("from layer 1"), "{}", r[9]);
    assert_eq!(std::fs::read(&out).unwrap(), b"mod file");
    for reply in &r[10..12] {
        assert!(bad(reply).contains("refusing to write"), "{reply}");
    }
    assert!(!s.path("game/x.txt").exists() && !s.path("mod/x.txt").exists());
    good(&r[12]);
}
