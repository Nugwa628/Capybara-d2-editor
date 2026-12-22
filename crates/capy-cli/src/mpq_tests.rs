#![allow(clippy::unwrap_used)]

use std::ffi::OsString;

use crate::args::{Command, MpqAction, MpqArgs, SourceArg, parse};

fn os(args: &[&str]) -> Vec<OsString> {
    args.iter().map(OsString::from).collect()
}

fn is_usage_error(args: &[&str]) -> bool {
    parse(&os(args)).is_err()
}

fn run_text(args: &[&str]) -> (Option<u8>, String, String) {
    let tmp = tempfile::tempdir().unwrap();
    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = crate::run_in(&os(args), tmp.path().to_path_buf(), &mut out, &mut err);
    (
        code,
        String::from_utf8(out).unwrap(),
        String::from_utf8(err).unwrap(),
    )
}

#[test]
fn help_lists_mpq_and_mcp_verbs() {
    let (code, out, _) = run_text(&["help"]);
    assert_eq!(code, Some(0));
    for verb in ["render", "index", "maps", "profiles", "mpq", "mcp", "help"] {
        assert!(out.contains(verb), "{verb} missing from help:\n{out}");
    }
}

fn mpq(from: SourceArg, action: MpqAction) -> Command {
    Command::Mpq(MpqArgs { from, action })
}

#[test]
fn mpq_subcommands_parse() {
    let archive = || SourceArg::Mpq("a.mpq".into());
    let profile = || SourceArg::Profile("vanilla".into());
    let path = || "data\\x.txt".to_owned();
    let cases: &[(&[&str], Command)] = &[
        (
            &["mpq", "info", "--mpq", "a.mpq"],
            mpq(archive(), MpqAction::Info),
        ),
        (
            &["MPQ", "INFO", "--Profile=vanilla"],
            mpq(profile(), MpqAction::Info),
        ),
        (
            &["mpq", "list", "--mpq", "a.mpq"],
            mpq(
                archive(),
                MpqAction::List {
                    filter: None,
                    limit: None,
                },
            ),
        ),
        (
            &[
                "mpq",
                "--limit",
                "3",
                "list",
                "--filter=Excel",
                "--profile",
                "vanilla",
            ],
            mpq(
                profile(),
                MpqAction::List {
                    filter: Some("Excel".into()),
                    limit: Some(3),
                },
            ),
        ),
        (
            &["mpq", "stat", "data\\x.txt", "--mpq", "a.mpq"],
            mpq(archive(), MpqAction::Stat { path: path() }),
        ),
        (
            &[
                "mpq",
                "read",
                "data\\x.txt",
                "--profile",
                "vanilla",
                "--layer",
                "2",
            ],
            mpq(
                profile(),
                MpqAction::Read {
                    path: path(),
                    layer: Some("2".into()),
                },
            ),
        ),
        (
            &[
                "mpq",
                "extract",
                "data\\x.txt",
                "--mpq",
                "a.mpq",
                "--out",
                "o.txt",
            ],
            mpq(
                archive(),
                MpqAction::Extract {
                    path: path(),
                    layer: None,
                    out: "o.txt".into(),
                },
            ),
        ),
    ];
    for (args, expected) in cases {
        assert_eq!(parse(&os(args)), Ok(Some(expected.clone())), "{args:?}");
    }
}

#[test]
fn bad_mpq_arguments_are_usage_errors() {
    for args in [
        &["mpq"][..],
        &["mpq", "nope", "--mpq", "a.mpq"],
        &["mpq", "info"],
        &["mpq", "list"],
        &["mpq", "info", "--mpq", "a.mpq", "--profile", "v"],
        &["mpq", "info", "x", "--mpq", "a.mpq"],
        &["mpq", "info", "--mpq"],
        &["mpq", "stat", "--mpq", "a.mpq"],
        &["mpq", "stat", "", "--mpq", "a.mpq"],
        &["mpq", "stat", "a", "b", "--mpq", "a.mpq"],
        &["mpq", "read", "a", "--mpq", "a.mpq", "--layer", "1"],
        &["mpq", "read", "a", "--mpq", "a.mpq", "--out", "o"],
        &["mpq", "extract", "a", "--mpq", "a.mpq"],
        &["mpq", "extract", "a", "--out", "o"],
        &["mpq", "list", "--mpq", "a.mpq", "--limit", "-1"],
        &["mpq", "list", "--mpq", "a.mpq", "--limit", "many"],
        &["mpq", "stat", "a", "--mpq", "a.mpq", "--filter", "x"],
        &["mpq", "info", "--mpq", "a.mpq", "--nope", "x"],
        &["mpq", "info", "--mpq", "a.mpq", "--mpq", "b.mpq"],
    ] {
        let (code, out, err) = run_text(args);
        assert_eq!(code, Some(2), "{args:?}: {err}");
        assert!(out.is_empty(), "{args:?}: {out}");
        assert!(err.starts_with("error: "), "{args:?}: {err}");
        assert!(err.contains("mpq extract <path>"), "{args:?}: {err}");
    }
}

#[test]
fn mcp_takes_a_profile_an_archive_or_neither() {
    let mcp = |from| Ok(Some(Command::Mcp { from }));
    assert_eq!(parse(&os(&["mcp"])), mcp(None));
    assert_eq!(
        parse(&os(&["mcp", "--mpq", "a.mpq"])),
        mcp(Some(SourceArg::Mpq("a.mpq".into())))
    );
    assert_eq!(
        parse(&os(&["mcp", "--profile=v"])),
        mcp(Some(SourceArg::Profile("v".into())))
    );
    for args in [
        &["mcp", "--profile", "v", "--mpq", "a.mpq"][..],
        &["mcp", "--mpq"],
        &["mcp", "x"],
    ] {
        assert!(is_usage_error(args), "{args:?}");
    }
}

#[test]
fn only_profile_reads_use_the_capybara_folder() {
    let uses = |args: &[&str]| parse(&os(args)).unwrap().unwrap().uses_home();
    assert!(!uses(&["mpq", "info", "--mpq", "a.mpq"]));
    assert!(!uses(&["mcp"]));
    assert!(!uses(&["mcp", "--mpq", "a.mpq"]));
    assert!(!uses(&["help", "mpq"]));
    assert!(uses(&["mpq", "info", "--profile", "v"]));
    assert!(uses(&["mcp", "--profile", "v"]));
    assert!(uses(&["profiles", "list"]));
}

#[test]
fn mpq_help() {
    for args in [
        &["help", "mpq"][..],
        &["mpq", "--help"],
        &["mpq", "read", "-h"],
    ] {
        let (code, out, _) = run_text(args);
        assert_eq!(code, Some(0), "{args:?}");
        for part in [
            "info", "list", "stat", "read", "extract", "--layer", "--out",
        ] {
            assert!(out.contains(part), "{args:?}: {part} missing:\n{out}");
        }
    }
    let (_, out, _) = run_text(&["help", "mcp"]);
    assert!(out.contains("--mpq") && out.contains("mpq_read"), "{out}");
}
