// SPDX-License-Identifier: Apache-2.0
// Copyright (C) 2026 Busbar Inc and contributors

//! The signed manifest carries `hook-ranking/declares.json`: the `contract_abi` range the loader refuses a
//! plugin outside of (plugins.yaml `declares:`). The hook contract is ABI 2, so the file pins min == max == 2.

use std::path::PathBuf;

#[test]
fn declares_json_exists_and_pins_the_contract_abi() {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../hook-ranking/declares.json");
    let text = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("{} must exist: {e}", path.display()));
    // No JSON crate in this package's dev-dependencies: compare the whitespace-free text. Exactly one key
    // (`contract_abi`) holding exactly `min` and `max`, both 2, in either key order.
    let compact: String = text.chars().filter(|c| !c.is_whitespace()).collect();
    let ok = [
        r#"{"contract_abi":{"min":2,"max":2}}"#,
        r#"{"contract_abi":{"max":2,"min":2}}"#,
    ];
    assert!(
        ok.contains(&compact.as_str()),
        "declares.json must be exactly {{\"contract_abi\":{{\"min\":2,\"max\":2}}}}, got: {compact}"
    );
}
