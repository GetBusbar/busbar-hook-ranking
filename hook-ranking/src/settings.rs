// SPDX-License-Identifier: Apache-2.0
// Copyright (C) 2026 Busbar Inc and contributors

//! The ranking hook's settings: one parse for `open` and `check`, so the DRY_RUN answer is exactly what `open`
//! will accept, and the plugin's own conversion of its one older shape (IF §7.2, §47: a plugin migrates inside
//! `open`, on every load path, keyed on its own markers). It runs once per open or reconfigure, never per
//! decision; the per-decision path is [`crate::rank`].
//!
//! A 1.5.5 bag was `{"policy": "<word>", "expected_units": {..}}`: the strategy was a setting. In 1.6 the
//! strategy is the view's `S_ROUTING_POLICY`, so the bag is `{"expected_units": {..}}` and `policy` is the
//! marker of the older shape: present means "convert, then serve" (the word is still checked, so a bag naming a
//! strategy this plugin never claimed is refused, as 1.5.5 refused it); absent means the bag is current and
//! nothing is written back. This plugin has no data, only settings, so there is no "newer" marker to refuse: a
//! key it does not know is an unknown setting (REFUSED R_CONFIG), exactly as the D_SCHEMA states.

use std::collections::BTreeMap;

use busbar_plugin_sdk::fail::{refused, Fail};
use serde::{Deserialize, Serialize};

use crate::rank::WORDS;
use crate::{Ranking, ERROR_SETTINGS_REFUSED};

/// The settings document in every shape this plugin accepts. A key that is present but of the wrong type
/// (`null` included) is refused, as 1.5.5 refused it; absent is `None`.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Bag {
    #[serde(default, deserialize_with = "present")]
    policy: Option<String>,
    #[serde(default, deserialize_with = "present")]
    expected_units: Option<BTreeMap<String, f64>>,
}

/// The legacy write-back drops `policy` and preserves the original tokens of the validated numbers.
#[derive(Deserialize, Serialize)]
struct CanonicalBag<'a> {
    #[serde(
        borrow,
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    expected_units: Option<BTreeMap<String, sonic_rs::LazyValue<'a>>>,
}

/// `Some` for any value the field's type accepts, so that `null` is the type's refusal and not "absent".
fn present<'de, D, T>(d: D) -> Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    T::deserialize(d).map(Some)
}

/// Reads the settings in every shape the plugin accepts. A refusal is REFUSED R_CONFIG naming the field, with
/// the plugin's error number 7150 and its alias in front.
pub(crate) fn load(bytes: &[u8]) -> Result<Ranking, Fail> {
    read(bytes).map_err(|why| {
        Fail::refused_because(refused::R_CONFIG, format!("ranking: {why}"))
            .with_error(ERROR_SETTINGS_REFUSED)
    })
}

/// Reads `bytes` (empty or blank = `{}`), validates them and converts the older shape.
fn read(bytes: &[u8]) -> Result<Ranking, String> {
    let bytes: &[u8] = match bytes.iter().find(|b| !b.is_ascii_whitespace()) {
        None => b"{}",
        Some(b'{') => bytes,
        Some(_) => {
            return Err(format!(
                "the settings must be an object, optionally with `expected_units` (a 1.5.5 `policy` is dropped on load); policy words are {WORDS:?}"
            ))
        }
    };
    let bag: Bag = sonic_rs::from_slice(bytes)
        .map_err(|e| format!("the settings are not valid: {}", words(&e)))?;
    if let Some(word) = bag.policy.as_deref().filter(|word| !WORDS.contains(word)) {
        return Err(format!(
            "no strategy '{}' (one of {WORDS:?})",
            word.escape_debug()
        ));
    }
    // A present override replaces the profile as a whole; an empty object restores the view's own expected units.
    for (class, units) in bag.expected_units.iter().flatten() {
        if class.is_empty() {
            return Err("settings.expected_units class names must not be empty".to_owned());
        }
        if !(units.is_finite() && *units >= 0.0) {
            return Err(format!(
                "settings.expected_units['{}'] must be a finite non-negative number",
                class.escape_debug()
            ));
        }
    }
    let canonical = if bag.policy.is_some() {
        let canonical = if bag.expected_units.is_some() {
            sonic_rs::from_slice(bytes)
                .map_err(|e| format!("the settings are not valid: {}", words(&e)))?
        } else {
            CanonicalBag {
                expected_units: None,
            }
        };
        Some(
            sonic_rs::to_vec(&canonical)
                .map_err(|_| "the canonical settings could not be encoded".to_owned())?,
        )
    } else {
        None
    };
    Ok(Ranking {
        expected_units: bag.expected_units.unwrap_or_default(),
        canonical,
    })
}

/// sonic-rs's words for `e`, without the ` at line L column C` and input fragment it appends: the fragment
/// would echo the operator's bag, and a refusal is one line.
fn words(e: &sonic_rs::Error) -> String {
    let mut text = e.to_string();
    if e.line() != 0 {
        let position = format!(" at line {} column {}", e.line(), e.column());
        let suffix = text.match_indices(&position).map(|(at, _)| at).find(|&at| {
            let rest = &text[at + position.len()..];
            rest.is_empty() || rest.starts_with("\n\n\t")
        });
        if let Some(at) = suffix {
            text.truncate(at);
        }
    }
    // Serde can quote a decoded key in the message itself.
    let mut words = String::with_capacity(text.len());
    for ch in text.chars() {
        if ch.is_control() || matches!(ch, '\u{2028}' | '\u{2029}') {
            words.extend(ch.escape_default());
        } else {
            words.push(ch);
        }
    }
    words
}
