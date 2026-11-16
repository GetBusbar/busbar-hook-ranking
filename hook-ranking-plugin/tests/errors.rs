// SPDX-License-Identifier: Apache-2.0
// Copyright (C) 2026 Busbar Inc and contributors

//! C-ERRORS (ABI-MIN3-INTERFACE §14 round 34; PLUGIN-ERROR-CODES): `docs/diagnostics.json` held against the
//! plugin's declared D_ERRORS, and against the number its refusals carry.

use busbar_hook_ranking::ERRORS;
use busbar_plugin_test::errors::{diagnostics, same_numbers};

/// The stamp name: the logic crate's package name (`plugin!` takes it from `CARGO_PKG_NAME`).
const STAMP: &str = "busbar-hook-ranking";

#[test]
fn diagnostics_json_matches_the_declared_error_numbers() {
    let file = diagnostics(include_bytes!("../../docs/diagnostics.json"), STAMP)
        .expect("docs/diagnostics.json is well-formed");
    // 7150 is the one number a refusal raises (`Fail::with_error`); it must be declared.
    same_numbers(&file, ERRORS, &[7150]).expect("the file and D_ERRORS agree");
}
