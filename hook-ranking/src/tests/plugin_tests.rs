// SPDX-License-Identifier: Apache-2.0
// Copyright (C) 2026 Busbar Inc and contributors

//! The settings the plugin accepts, the 1.5.5 `policy` conversion `open` does (IF §7.2) and the plugin's
//! declared error numbers. The plugin itself is driven through the kind conformance run in
//! `testing/conformance/cases.toml`.

use busbar_plugin_sdk::fail::refused;
use busbar_plugin_sdk::json;

use crate::settings::load;
use crate::{ERRORS, ERROR_SETTINGS_REFUSED};

/// A current bag converts to nothing: one read, no write back.
#[test]
fn a_current_bag_is_served_as_it_is_and_writes_nothing() {
    for text in [
        "{}",
        "",
        "  \n",
        r#"{"expected_units":{}}"#,
        r#"{"expected_units":{"input":0,"output":1.5,"large":1e308}}"#,
    ] {
        let loaded = load(text.as_bytes()).unwrap_or_else(|e| panic!("{text:?}: {e:?}"));
        assert!(loaded.canonical.is_none(), "{text:?} wrote a canonical bag");
    }
    let loaded = load(br#"{"expected_units":{"input":2.5,"output":0}}"#).unwrap();
    assert_eq!(loaded.expected_units.get("input"), Some(&2.5));
    assert_eq!(loaded.expected_units.get("output"), Some(&0.0));
    assert_eq!(loaded.expected_units.len(), 2);
}

/// A 1.5.5 bag names the strategy as `policy`: it is converted away, and the canonical bag (without it, and
/// keeping `expected_units` as written) is what `settled` hands back.
#[test]
fn a_1_5_5_policy_key_is_dropped_into_the_canonical_bag() {
    for (older, canonical) in [
        (r#"{"policy":"cheapest"}"#, "{}"),
        (
            r#"{"policy":"usage","expected_units":{}}"#,
            r#"{"expected_units":{}}"#,
        ),
        (
            r#"{"policy":"fastest","expected_units":{"input":2.5}}"#,
            r#"{"expected_units":{"input":2.5}}"#,
        ),
        (
            r#"{
                "policy": "usage",
                "expected_units": {
                    "input": 1,
                    "fraction": 0.12345678901234567890123456789,
                    "input": 9007199254740993
                }
            }"#,
            r#"{"expected_units":{"fraction":0.12345678901234567890123456789,"input":9007199254740993}}"#,
        ),
    ] {
        let loaded = load(older.as_bytes()).unwrap_or_else(|e| panic!("{older}: {e:?}"));
        let written = loaded.canonical.expect("an older bag is converted");
        assert_eq!(std::str::from_utf8(&written).unwrap(), canonical, "{older}");
        // The canonical bag is a fixed point: loading it converts nothing.
        let again = load(&written).unwrap();
        assert!(
            again.canonical.is_none(),
            "{canonical} is not a fixed point"
        );
        assert_eq!(again.expected_units, loaded.expected_units);
    }
    for word in crate::rank::WORDS {
        let bag = format!(r#"{{"policy":"{word}"}}"#);
        assert!(load(bag.as_bytes()).is_ok(), "{bag}");
    }
}

/// Every refusal is REFUSED R_CONFIG with the plugin's error number, in words that start with the alias.
#[test]
fn bad_settings_are_refused_in_words_with_the_declared_number() {
    for text in [
        "null",
        "[]",
        "1",
        r#""x""#,
        r#"{"policy":null}"#,
        r#"{"policy":3}"#,
        r#"{"policy":"weighted"}"#,
        r#"{"policy":"Cheapest"}"#,
        r#"{"policy":"usage","unknown":1}"#,
        r#"{"unknown":1}"#,
        r#"{"expected_units":null}"#,
        r#"{"expected_units":[]}"#,
        r#"{"expected_units":{"":1}}"#,
        r#"{"expected_units":{"input":-1}}"#,
        r#"{"expected_units":{"input":"1"}}"#,
        r#"{"expected_units":{"input":null}}"#,
        r#"{"expected_units":{"input":1e309}}"#,
        r#"{"policy":"usage""#,
        "{",
    ] {
        let Err(fail) = load(text.as_bytes()) else {
            panic!("{text} must be refused");
        };
        assert_eq!(fail.code(), refused::R_CONFIG, "{text}");
        assert_eq!(fail.error(), ERROR_SETTINGS_REFUSED, "{text}");
        assert!(
            fail.text().starts_with("ranking: "),
            "{text}: {}",
            fail.text()
        );
    }
}

/// The refusal names what is wrong, so an operator can fix it.
#[test]
fn the_refusal_text_names_the_field() {
    let text = |bag: &str| load(bag.as_bytes()).expect_err("refused").text().to_owned();
    // The refusal names what is wrong, so an operator can fix it.
    assert!(text(r#"{"policy":null}"#).contains("settings.policy must be a string"));
    assert!(text(r#"{"policy":3}"#).contains("settings.policy must be a string"));
    assert!(
        text(r#"{"expected_units":null}"#).contains("settings.expected_units must be an object")
    );
    assert!(text(r#"{"expected_units":[]}"#).contains("settings.expected_units must be an object"));
    assert!(text(r#"{"expected_units":{"a":"x"}}"#)
        .contains("settings.expected_units['a'] must be a finite non-negative number"));
    assert!(text(r#"{"policy":"weighted"}"#).contains("weighted"));
    assert!(text(r#"{"policy":"weighted"}"#).contains("cheapest"));
    assert!(text(r#"{"expected_units":{"input":-1}}"#).contains("expected_units['input']"));
    assert!(text(r#"{"expected_units":{"":1}}"#).contains("must not be empty"));
    assert!(text(r#"{"bogus":1}"#).contains("bogus"));
}

/// The D_SCHEMA's `policy` enum is exactly the words `check` accepts, so the published schema and the
/// settings parse cannot disagree about a 1.5.5 bag.
#[test]
fn the_schema_policy_words_are_the_claimed_words() {
    #[derive(serde::Deserialize)]
    struct Schema {
        properties: Properties,
    }
    #[derive(serde::Deserialize)]
    struct Properties {
        policy: Policy,
    }
    #[derive(serde::Deserialize)]
    struct Policy {
        #[serde(rename = "enum")]
        words: Vec<String>,
    }
    let schema: Schema = json::parse_str(crate::SETTINGS_SCHEMA).expect("the schema is JSON");
    assert_eq!(schema.properties.policy.words, crate::rank::WORDS);
}

/// The declared numbers are D_ERRORS' grammar: strictly ascending, in 1..=9999, and include the one the
/// refusals carry.
#[test]
fn the_declared_error_numbers_are_ascending_and_cover_the_refusals() {
    assert!(ERRORS.windows(2).all(|w| w[0] < w[1]));
    assert!(ERRORS.iter().all(|n| (1..=9999).contains(n)));
    assert!(ERRORS.contains(&ERROR_SETTINGS_REFUSED));
    assert_eq!(ERRORS, &[7150]);
}

/// A malformed bag is refused in the parser's words on one line: no ` at line L column C` and no fragment of
/// the operator's bag.
#[test]
fn a_malformed_bag_is_refused_in_one_line_without_the_fragment() {
    for bag in [
        r#"{"policy":"cheapest"x"#,
        "{\n\"policy\":\n\"cheapest\"x\n}",
    ] {
        let text = load(bag.as_bytes()).expect_err("refused").text().to_owned();
        assert!(!text.contains('\n'), "{text:?}");
        assert!(!text.contains(" at line "), "{text:?}");
        assert!(!text.contains("cheapest"), "{text:?}");
    }
}

#[test]
fn an_unknown_key_with_control_characters_is_reported_on_one_line() {
    let bag = br#"{"expected\n\tunits": {}}"#;
    let fail = load(bag).expect_err("refused");
    let text = fail.text();
    assert!(
        text.contains(r#"unknown field `expected\n\tunits`"#),
        "{text:?}"
    );
    assert!(!text.contains(char::is_control), "{text:?}");
    assert!(!text.contains(" at line "), "{text:?}");
}

/// codeaudit round 1: an `expected_units` class or a `policy` word carrying control characters is named escaped,
/// so the refusal stays one line.
#[test]
fn a_class_or_word_with_control_characters_is_reported_on_one_line() {
    for bag in [
        &br#"{"expected_units":{"a\nb\u001b":-1}}"#[..],
        br#"{"policy":"cheap\nest"}"#,
    ] {
        let fail = load(bag).expect_err("refused");
        let text = fail.text();
        assert!(!text.contains(char::is_control), "{text:?}");
        assert!(text.contains(r"\n"), "{text:?}");
    }
}

/// C-ERRORS: `docs/diagnostics.json` lists exactly the declared numbers, each under this plugin's stamp name.
#[test]
fn diagnostics_json_matches_the_declared_error_numbers() {
    #[derive(serde::Deserialize)]
    struct Entry {
        code: String,
        number: u16,
        plugin: String,
    }
    let entries: Vec<Entry> =
        json::parse_str(include_str!("../../../docs/diagnostics.json")).expect("the file is JSON");
    let numbers: Vec<u16> = entries.iter().map(|e| e.number).collect();
    assert_eq!(numbers, ERRORS);
    for e in &entries {
        assert_eq!(e.plugin, env!("CARGO_PKG_NAME"));
        assert_eq!(e.code, format!("BUSBAR-{}-{}", e.plugin, e.number));
    }
}
