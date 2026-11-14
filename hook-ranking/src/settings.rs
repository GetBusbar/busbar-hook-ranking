// SPDX-License-Identifier: Apache-2.0
// Copyright (C) 2026 Busbar Inc and contributors

//! The ranking hook's settings: parsing `open`'s document, validating and committing a `configure`
//! push, and the configuration checkpoint. This runs once per open or push, never per decision, so
//! it is a cold module; the per-decision path is [`crate::door`].

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use busbar_contract::abi::sdk::hook::{ConfigureCheckpoint, Hook, HookOpen};

use crate::door::{state, Ranking, CONFIGURE_REFUSED};
use crate::{ALIAS, WORDS};

/// The settings document a push or `open` carries, as the SDK's `Hook::configure` hands it over.
pub(crate) type Settings = serde_json::Map<String, serde_json::Value>;

/// Error returned when the configure checkpoint cannot be serialised.
const CHECKPOINT_ENCODING_FAILED: &str = "ranking configuration checkpoint encoding failed";

/// The last applied configure version and revision, with the immutable expected-units profile.
#[derive(Debug, Default)]
pub(crate) struct Configuration {
    pub(crate) version: u64,
    pub(crate) revision: u64,
    pub(crate) expected_units: Arc<BTreeMap<String, f64>>,
}

impl Ranking {
    pub(crate) fn apply_configuration(
        &self,
        settings: &Settings,
        version: u64,
    ) -> Result<ConfigureCheckpoint, String> {
        let mut applied = self.1.lock().unwrap_or_else(|e| e.into_inner());
        let result = (|| {
            let selected_policy = configured(settings)?;
            let selected_units = expected_units(settings)?;
            if version < applied.version {
                return checkpoint(
                    applied.revision,
                    applied.version,
                    self.word(),
                    &applied.expected_units,
                );
            }
            let index = selected_policy.unwrap_or_else(|| self.index());
            let units = selected_units
                .map(Arc::new)
                .unwrap_or_else(|| Arc::clone(&applied.expected_units));
            let revision = applied
                .revision
                .checked_add(1)
                .ok_or_else(|| "ranking configuration revision exhausted".to_string())?;
            let snapshot = checkpoint(revision, version, WORDS[index], &units)?;
            self.0.store(state(index, &units), Ordering::Release);
            applied.expected_units = units;
            applied.version = version;
            applied.revision = revision;
            Ok(snapshot)
        })();
        drop(applied);
        if let Err(why) = &result {
            tracing::warn!(diag = %CONFIGURE_REFUSED, "{ALIAS}: configure() rejected: {why}");
        }
        result
    }
}

/// The complete configuration checkpoint: the live policy word and expected-units profile.
fn checkpoint(
    revision: u64,
    version: u64,
    policy: &str,
    units: &BTreeMap<String, f64>,
) -> Result<ConfigureCheckpoint, String> {
    let mut bytes = b"{\"policy\":".to_vec();
    serde_json::to_writer(&mut bytes, policy)
        .map_err(|_| CHECKPOINT_ENCODING_FAILED.to_string())?;
    bytes.extend_from_slice(b",\"expected_units\":");
    serde_json::to_writer(&mut bytes, units).map_err(|_| CHECKPOINT_ENCODING_FAILED.to_string())?;
    bytes.push(b'}');
    ConfigureCheckpoint::new(revision, version, bytes)
}

/// The refusal (without the alias prefix: the caller adds it once) for an unknown setting.
fn unknown_key(settings: &Settings) -> Result<(), String> {
    match settings.keys().find(|k| !matches!(k.as_str(), "policy" | "expected_units")) {
        Some(k) => Err(format!(
            "unknown setting '{}' (settings are `policy` and `expected_units`; policy is one of {WORDS:?})",
            k.escape_debug()
        )),
        None => Ok(()),
    }
}

/// A present override replaces the profile as a whole; an empty object restores plane defaults.
fn expected_units(settings: &Settings) -> Result<Option<BTreeMap<String, f64>>, String> {
    let Some(value) = settings.get("expected_units") else {
        return Ok(None);
    };
    let object = value.as_object().ok_or_else(|| {
        "settings.expected_units must be an object mapping class names to finite non-negative numbers"
            .to_string()
    })?;
    let mut units = BTreeMap::new();
    for (class, value) in object {
        if class.is_empty() {
            return Err("settings.expected_units class names must not be empty".to_string());
        }
        let number = value
            .as_f64()
            .filter(|v| v.is_finite() && *v >= 0.0)
            .ok_or_else(|| {
                format!(
                    "settings.expected_units['{}'] must be a finite non-negative number",
                    class.escape_debug()
                )
            })?;
        units.insert(class.clone(), number);
    }
    Ok(Some(units))
}

/// `policy`'s value to its index in [`WORDS`], or the refusal in words (no alias prefix).
fn policy_index(value: &serde_json::Value) -> Result<usize, String> {
    let word = value
        .as_str()
        .ok_or_else(|| format!("settings.policy must be a string, one of {WORDS:?}"))?;
    WORDS
        .iter()
        .position(|w| *w == word)
        .ok_or_else(|| format!("no strategy '{}' (one of {WORDS:?})", word.escape_debug()))
}

/// The strategy part of `configure`: `Ok(None)` retains the word (no `policy` pushed),
/// `Ok(Some(i))` selects [`WORDS`]`[i]`, and `Err` is the bare NACK reason. The caller validates
/// the expected-units profile before committing either part.
pub(crate) fn configured(settings: &Settings) -> Result<Option<usize>, String> {
    unknown_key(settings)?;
    settings.get("policy").map(policy_index).transpose()
}

/// Opens a [`Ranking`] from `{"policy": "<word>"}`, with an optional `expected_units` map.
#[derive(Debug)]
pub struct Open;

impl HookOpen for Open {
    fn open(settings: &str) -> Result<Box<dyn Hook>, String> {
        let settings = if settings.trim().is_empty() {
            "{}"
        } else {
            settings
        };
        let doc: serde_json::Value = serde_json::from_str(settings)
            .map_err(|e| format!("{ALIAS}: the settings are not JSON: {e}"))?;
        let obj = doc.as_object().ok_or_else(|| {
            format!(
                "{ALIAS}: the settings must be an object {{\"policy\": \"<word>\"}}, optionally with `expected_units`; policy is one of {WORDS:?}"
            )
        })?;
        unknown_key(obj).map_err(|why| format!("{ALIAS}: {why}"))?;
        let index = policy_index(
            obj.get("policy")
                .ok_or_else(|| format!("{ALIAS}: settings.policy is required"))?,
        )
        .map_err(|why| format!("{ALIAS}: {why}"))?;
        let units = expected_units(obj)
            .map_err(|why| format!("{ALIAS}: {why}"))?
            .unwrap_or_default();
        // Every later configure answers with the complete checkpoint, so a profile that cannot be
        // checkpointed with the opened policy would open and then NACK every push that keeps it.
        // Refuse it here, in configure's words.
        checkpoint(1, 0, WORDS[index], &units).map_err(|why| format!("{ALIAS}: {why}"))?;
        Ok(Box::new(Ranking(
            AtomicUsize::new(state(index, &units)),
            Mutex::new(Configuration {
                version: 0,
                revision: 0,
                expected_units: Arc::new(units),
            }),
        )))
    }
}
