// SPDX-License-Identifier: Apache-2.0
// Copyright (C) 2026 Busbar Inc and contributors

//! LR-185 abi-names (busbar-release LINT-RULES): the plugin's source names no SDK wire path, so an ABI swap changes no
//! line here (the SDK's typed trait and adapter own the wire). The scan is busbar-release's `abi_names`: paths rooted
//! at `busbar_plugin_sdk`, written out or grouped; a plugin's own names are its own. Comments and string literals are
//! left out, and `tests` directories and `*tests.rs` files are skipped.

/// The SDK's crate name: every banned path starts here.
const ROOT: &str = "busbar_plugin_sdk";

/// First segments under the root a plugin may not name: the wire modules.
const MODULES: &[&str] = &[
    "__wire", "records", "ffi", "types", "call", "wire", "bridge", "kinds",
];

/// Two-segment paths a plugin may not name: a kind's tags, the host table, the raw NEED surface.
const PAIRS: &[(&str, &str)] = &[
    ("need", "need"),
    ("need", "ChainBytes"),
    ("host", "Host"),
    ("host", "HostFns"),
    ("secret", "tag"),
    ("auth", "tag"),
    ("hook", "tag"),
    ("export", "tag"),
    ("store", "tag"),
    ("plane", "tag"),
    ("transport", "tag"),
];

/// Items a plugin may not name directly under the root: the call and out shapes, the status, the host table.
const ITEMS: &[&str] = &["Call", "RawOut", "Status", "HostFns"];

#[derive(PartialEq)]
enum Tok {
    Word(String),
    Path,
    Open,
    Close,
    Comma,
    Star,
    Bang,
    Semi,
}

fn is_pair_parent(seg: &str) -> bool {
    PAIRS.iter().any(|(first, _)| *first == seg)
}

/// Each banned SDK path in `src`, with its 1-based line (`busbar_plugin_sdk::records`, `..::secret::tag`).
fn scan(src: &str) -> Vec<(usize, String)> {
    let toks = tokens(src);
    let mut found = Vec::new();
    for i in 0..toks.len() {
        if toks[i].1 == Tok::Word(ROOT.into()) {
            if toks.get(i + 1).is_some_and(|t| t.1 == Tok::Path) {
                walk_tree(&toks, i + 2, &mut vec![ROOT.to_owned()], &mut found);
            } else if i > 0
                && matches!(&toks[i - 1].1, Tok::Word(w) if w == "use" || w == "crate")
                && toks
                    .get(i + 1)
                    .is_some_and(|t| matches!(&t.1, Tok::Word(w) if w == "as"))
            {
                found.push((toks[i].0, format!("{ROOT} as ...")));
            }
        }
    }
    found
}

/// The use-tree at `toks[at..]` under `prefix`; returns the index past it.
fn walk_tree(
    toks: &[(usize, Tok)],
    at: usize,
    prefix: &mut Vec<String>,
    found: &mut Vec<(usize, String)>,
) -> usize {
    match toks.get(at) {
        Some((line, Tok::Star)) => {
            if prefix.len() == 2 && is_pair_parent(&prefix[1]) {
                found.push((*line, format!("{}::*", prefix.join("::"))));
            }
            at + 1
        }
        Some((line, Tok::Word(seg))) => {
            prefix.push(seg.clone());
            let next = toks.get(at + 1).map(|(_, tok)| tok);
            let bare_parent = prefix.len() == 2
                && is_pair_parent(seg)
                && !matches!(next, Some(Tok::Path | Tok::Bang));
            if banned(&prefix[1..])
                || bare_parent
                || (prefix.len() == 3 && seg == "self" && is_pair_parent(&prefix[1]))
            {
                found.push((*line, prefix.join("::")));
            }
            let end = if next == Some(&Tok::Path) {
                walk_tree(toks, at + 2, prefix, found)
            } else {
                at + 1
            };
            prefix.pop();
            end
        }
        Some((_, Tok::Open)) => {
            let mut i = at + 1;
            while let Some((_, t)) = toks.get(i) {
                match t {
                    Tok::Close => return i + 1,
                    Tok::Comma => i += 1,
                    _ => {
                        let next = walk_tree(toks, i, prefix, found);
                        i = next.max(i + 1);
                    }
                }
            }
            i
        }
        _ => at,
    }
}

fn banned(path: &[String]) -> bool {
    match path {
        [first] => MODULES.contains(&first.as_str()) || ITEMS.contains(&first.as_str()),
        [first, second] => PAIRS.contains(&(first.as_str(), second.as_str())),
        _ => false,
    }
}

/// Words and path, import and macro punctuation with their line, excluding comments and literals.
fn tokens(src: &str) -> Vec<(usize, Tok)> {
    let mut out = Vec::new();
    let (mut line, mut chars) = (1, src.chars().peekable());
    while let Some(c) = chars.next() {
        let mut look = chars.clone();
        match (c, look.next(), look.next()) {
            ('\n', _, _) => line += 1,
            ('/', Some('/'), _) => skip_to(&mut chars, &mut line, "\n"),
            ('/', Some('*'), _) => skip_to(&mut chars, &mut line, "*/"),
            ('"', _, _) => skip_string(&mut chars, &mut line, 0),
            ('\'', Some('\\'), _) => skip_to(&mut chars, &mut line, "'"),
            ('\'', Some(_), Some('\'')) => {
                chars.nth(1);
            }
            (':', Some(':'), _) => {
                chars.next();
                out.push((line, Tok::Path));
            }
            ('{', _, _) => out.push((line, Tok::Open)),
            ('}', _, _) => out.push((line, Tok::Close)),
            (',', _, _) => out.push((line, Tok::Comma)),
            ('*', _, _) => out.push((line, Tok::Star)),
            ('!', _, _) => out.push((line, Tok::Bang)),
            (';', _, _) => out.push((line, Tok::Semi)),
            (c, _, _) if c.is_alphabetic() || c == '_' => {
                let mut word = String::from(c);
                while let Some(c) = chars.next_if(|c| c.is_alphanumeric() || *c == '_') {
                    word.push(c);
                }
                if matches!(word.as_str(), "r" | "br") && matches!(chars.peek(), Some('#' | '"')) {
                    let mut look = chars.clone();
                    let mut hashes = 0;
                    while look.peek() == Some(&'#') {
                        look.next();
                        hashes += 1;
                    }
                    if look.next() == Some('"') {
                        chars = look;
                        skip_string(&mut chars, &mut line, hashes);
                        continue;
                    }
                }
                out.push((line, Tok::Word(word)));
            }
            _ => {}
        }
    }
    out
}

type Chars<'a> = std::iter::Peekable<std::str::Chars<'a>>;

/// Past the next `end` (counting lines).
fn skip_to(chars: &mut Chars<'_>, line: &mut usize, end: &str) {
    let mut tail = String::new();
    for c in chars.by_ref() {
        if c == '\n' {
            *line += 1;
        }
        tail.push(c);
        if tail.ends_with(end) {
            return;
        }
    }
}

/// Past a string literal's closing quote (and `hashes` `#` for a raw one), counting lines.
fn skip_string(chars: &mut Chars<'_>, line: &mut usize, hashes: usize) {
    while let Some(c) = chars.next() {
        match c {
            '\\' if hashes == 0 => {
                chars.next();
            }
            '\n' => *line += 1,
            '"' if (0..hashes).all(|_| chars.next_if_eq(&'#').is_some()) => return,
            _ => {}
        }
    }
}

fn scan_dir(dir: &std::path::Path, found: &mut Vec<String>) {
    for entry in std::fs::read_dir(dir).expect("src is readable") {
        let path = entry.expect("an entry").path();
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("")
            .to_owned();
        if path.is_dir() {
            if name != "tests" {
                scan_dir(&path, found);
            }
        } else if name.ends_with(".rs") && !name.ends_with("tests.rs") {
            for (line, sdk_path) in scan(&std::fs::read_to_string(&path).expect("a source file")) {
                found.push(format!("{}:{line}: names `{sdk_path}`", path.display()));
            }
        }
    }
}

#[test]
fn the_source_names_no_sdk_wire_path() {
    let mut found = Vec::new();
    for krate in [
        env!("CARGO_MANIFEST_DIR"),
        concat!(env!("CARGO_MANIFEST_DIR"), "-plugin"),
    ] {
        scan_dir(&std::path::Path::new(krate).join("src"), &mut found);
    }
    assert!(
        found.is_empty(),
        "the typed interface hides the wire:\n{}",
        found.join("\n")
    );
}

#[test]
fn scan_catches_direct_grouped_parent_and_aliased_sdk_imports() {
    for sample in [
        "use busbar_plugin_sdk::records::Reply;",
        "use busbar_plugin_sdk::{host::HostFns, typed::Fail};",
        "use busbar_plugin_sdk::hook;",
        "use busbar_plugin_sdk::hook as kind;",
        "use busbar_plugin_sdk::hook::*;",
        "use busbar_plugin_sdk::hook::{self, tag};",
        "use busbar_plugin_sdk as sdk;",
        "use busbar_plugin_sdk::export;",
        "use busbar_plugin_sdk::export; !ready",
        "use busbar_plugin_sdk::export::tag;",
    ] {
        assert!(
            !scan(sample).is_empty(),
            "expected scan to flag banned import: {sample}"
        );
    }
    for allowed in [
        "use busbar_plugin_sdk::typed::hook::Hook;",
        "use busbar_plugin_sdk::host::HostExt;",
        "use busbar_plugin_sdk::json;",
    ] {
        assert!(
            scan(allowed).is_empty(),
            "expected scan to allow typed import: {allowed}"
        );
    }
}

#[test]
fn scan_allows_the_export_macro_but_checks_its_arguments() {
    assert!(scan("busbar_plugin_sdk::export!(busbar_hook_ranking::PLUGIN);").is_empty());
    assert_eq!(
        scan("busbar_plugin_sdk::export!(busbar_plugin_sdk::export::tag);"),
        vec![(1, "busbar_plugin_sdk::export::tag".to_owned())]
    );
}

#[test]
fn scan_does_not_treat_raw_identifiers_as_raw_strings() {
    assert_eq!(
        scan("let r#type = 0;\nuse busbar_plugin_sdk::records::Reply;\nlet s = r#\"busbar_plugin_sdk::records::Reply\"#;"),
        vec![(2, "busbar_plugin_sdk::records::Reply".to_owned())]
    );
}
