// SPDX-License-Identifier: Apache-2.0
// Copyright (C) 2026 Busbar Inc and contributors

//! The ranking hook's own settings conversion (IF §7.2, §47: a plugin migrates inside `open`, on every load
//! path, keyed on its own markers). Reached only from [`crate::settings::load`], which `open` and `check` call.
//!
//! One older shape exists. A 1.5.5 bag was `{"policy": "<word>", "expected_units": {..}}`: the strategy was a
//! setting. In 1.6 the strategy is the view's `S_ROUTING_POLICY`, so the bag is `{"expected_units": {..}}` and
//! `policy` is the marker of the older shape: its presence means "convert, then serve" (the word is still
//! checked, so a bag naming a strategy this plugin never claimed is refused, as 1.5.5 refused it); its absence
//! means the bag is current and nothing is written back. This plugin has no data, only settings, so there is no
//! "newer" marker to refuse: a key it does not know is an unknown setting (REFUSED R_CONFIG), exactly as the
//! D_SCHEMA states.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use sonic_rs::RawNumber;

use crate::rank::WORDS;

/// The settings document in every shape this plugin accepts. A key that is present but of the wrong type
/// (`null` included) is refused, as 1.5.5 refused it; absent is `None`.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Bag {
    #[serde(default, deserialize_with = "present")]
    policy: Option<String>,
    #[serde(default, deserialize_with = "present")]
    expected_units: Option<BTreeMap<String, RawNumber>>,
}

/// `Some` for any value the field's type accepts, so that `null` is the type's refusal and not "absent".
fn present<'de, D, T>(d: D) -> Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    T::deserialize(d).map(Some)
}

/// The canonical bag: what `settled` returns for a converted one (no `policy`).
#[derive(Serialize)]
struct Canonical<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    expected_units: Option<&'a BTreeMap<String, f64>>,
}

/// A bag read and validated: the overrides, and the canonical bytes when the bag was an older shape.
pub(crate) struct Converted {
    pub(crate) expected_units: BTreeMap<String, f64>,
    pub(crate) canonical: Option<Vec<u8>>,
}

/// Reads `bytes` (empty or blank = `{}`), validates it and converts an older shape. The refusal is plain text
/// without the alias prefix (the caller adds it once).
pub(crate) fn convert(bytes: &[u8]) -> Result<Converted, String> {
    let bytes: &[u8] = if bytes.iter().all(u8::is_ascii_whitespace) {
        b"{}"
    } else {
        bytes
    };
    if bytes.iter().find(|b| !b.is_ascii_whitespace()) != Some(&b'{') {
        return Err(format!(
            "the settings must be an object, optionally with `expected_units` (a 1.5.5 `policy` is dropped on load); policy words are {WORDS:?}"
        ));
    }
    let bag: Bag =
        sonic_rs::from_slice(bytes).map_err(|e| format!("the settings are not valid: {e}"))?;
    let older = match &bag.policy {
        None => false,
        Some(word) => {
            if !WORDS.contains(&word.as_str()) {
                return Err(format!(
                    "no strategy '{}' (one of {WORDS:?})",
                    word.escape_debug()
                ));
            }
            true
        }
    };
    let supplied = bag.expected_units.is_some();
    let units = expected_units(bag.expected_units)?;
    let canonical = if older {
        let canonical = Canonical {
            expected_units: supplied.then_some(&units),
        };
        Some(
            sonic_rs::to_vec(&canonical)
                .map_err(|_| "the canonical settings could not be encoded".to_owned())?,
        )
    } else {
        None
    };
    Ok(Converted {
        expected_units: units,
        canonical,
    })
}

/// A present override replaces the profile as a whole; an empty object restores plane defaults. Every class
/// name is non-empty and every value a finite, non-negative number.
fn expected_units(
    supplied: Option<BTreeMap<String, RawNumber>>,
) -> Result<BTreeMap<String, f64>, String> {
    let mut units = BTreeMap::new();
    for (class, raw) in supplied.unwrap_or_default() {
        if class.is_empty() {
            return Err("settings.expected_units class names must not be empty".to_owned());
        }
        let number = raw
            .as_str()
            .parse::<f64>()
            .ok()
            .filter(|v| v.is_finite() && *v >= 0.0)
            .ok_or_else(|| {
                format!(
                    "settings.expected_units['{}'] must be a finite non-negative number",
                    class.escape_debug()
                )
            })?;
        units.insert(class, number);
    }
    Ok(units)
}
