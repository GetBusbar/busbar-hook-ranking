// SPDX-License-Identifier: Apache-2.0
// Copyright (C) 2026 Busbar Inc and contributors

//! The ranking hook's settings entry: one parse for `open` and `check`, so the DRY_RUN answer is exactly what
//! `open` will accept (IF §7.2). It runs once per open or reconfigure, never per decision, so it is a cold
//! module; the per-decision path is [`crate::rank`].

use std::collections::BTreeMap;

use busbar_plugin_abi::fail::{refused, Fail};

use crate::{migrate, ALIAS, ERROR_SETTINGS_REFUSED};

/// What `open` keeps: the live overrides, and the canonical bag when the bag read was an older shape.
pub(crate) struct Loaded {
    pub(crate) expected_units: BTreeMap<String, f64>,
    pub(crate) canonical: Option<Vec<u8>>,
}

/// Reads the settings in every shape the plugin accepts. A refusal is REFUSED R_CONFIG naming the field, with
/// the plugin's error number 7150.
pub(crate) fn load(bytes: &[u8]) -> Result<Loaded, Fail> {
    match migrate::convert(bytes) {
        Ok(c) => Ok(Loaded {
            expected_units: c.expected_units,
            canonical: c.canonical,
        }),
        Err(why) => Err(
            Fail::refused_because(refused::R_CONFIG, format!("{ALIAS}: {why}"))
                .with_error(ERROR_SETTINGS_REFUSED),
        ),
    }
}
