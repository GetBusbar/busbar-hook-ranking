// SPDX-License-Identifier: Apache-2.0
// Copyright (C) 2026 Busbar Inc and contributors

//! The signed manifest carries `hook-ranking/declares.json`: the `contract_abi` range the loader refuses a
//! plugin outside of (plugins.yaml `declares:`). The hook contract is ABI 2, so the file pins min == max == 2.

use std::path::PathBuf;

use busbar_plugin_sdk::json::{self, JsonContainerTrait, JsonValueTrait};

fn validate_declares(text: &str) -> Result<(u64, u64), String> {
    let root = json::parse_value(text.as_bytes()).map_err(|e| e.message())?;
    let obj = root
        .as_object()
        .ok_or_else(|| "declares root must be an object".to_owned())?;
    if obj.len() != 1 {
        return Err(format!("expected 1 top-level key, found {}", obj.len()));
    }
    let Some((key, abi_val)) = obj.iter().next() else {
        return Err("missing contract_abi".to_owned());
    };
    if key != "contract_abi" {
        return Err(format!("unexpected top-level key {key:?}"));
    }
    let inner = abi_val
        .as_object()
        .ok_or_else(|| "contract_abi must be an object".to_owned())?;
    if inner.len() != 2 {
        return Err(format!(
            "contract_abi must have 2 keys, found {}",
            inner.len()
        ));
    }
    let mut min = None;
    let mut max = None;
    for (k, v) in inner.iter() {
        let Some(num) = v.as_u64() else {
            return Err(format!("contract_abi.{k} must be an unsigned integer"));
        };
        match k {
            "min" => min = Some(num),
            "max" => max = Some(num),
            other => return Err(format!("unexpected contract_abi key {other:?}")),
        }
    }
    Ok((
        min.ok_or_else(|| "missing contract_abi.min".to_owned())?,
        max.ok_or_else(|| "missing contract_abi.max".to_owned())?,
    ))
}

#[test]
fn declares_json_exists_and_pins_the_contract_abi() {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../hook-ranking/declares.json");
    let text = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("{} must exist: {e}", path.display()));
    let (min, max) = validate_declares(&text)
        .unwrap_or_else(|e| panic!("{} must be valid declares JSON: {e}", path.display()));
    assert_eq!(min, 2);
    assert_eq!(max, 2);
}

#[test]
fn declares_parser_rejects_mangled_keys_and_extra_fields() {
    assert!(validate_declares(r#"{"contract_ abi":{"min":2,"max":2}}"#).is_err());
    assert!(validate_declares(r#"{"contract_abi":{"m in":2,"max":2}}"#).is_err());
    assert!(validate_declares(r#"{"contract_abi":{"min":2,"max":2,"extra":1}}"#).is_err());
    assert!(validate_declares(r#"{"contract_abi":{"min":2}}"#).is_err());
}
