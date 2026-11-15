// SPDX-License-Identifier: Apache-2.0
// Copyright (C) 2026 Busbar Inc and contributors

//! The Statement the ranking door states, read back field by field: the four hook word marks and
//! the hook tail (class, prompt grant, user grant), as the plugin states them. The Statement's
//! lists are the door's tables (same length); the strings are read from the Statement's rendering
//! (`rendering_of` and `rendering::read`), which is safe, without unsafe.

use crate::door::{MARKS, REWRITES, STATEMENT, TAIL};
use crate::{NAME, WORDS};
use busbar_contract::abi::hook::{CLASS_GATE, PROMPT_NO, USER_NO};
use busbar_contract::abi::mechanism::door::{MARK_WORD_HOOK, REWRITE_ALIAS};
use busbar_contract::abi::mechanism::rendering;

/// The ranking door's Statement, read back from its rendering.
fn rendered() -> rendering::Read {
    let bytes = busbar_plugin_test::rendering_of(crate::linked::door).expect("the door renders");
    rendering::read(&bytes).expect("the rendering reads back")
}

/// Every claimed word is one hook-class word mark, in `WORDS`' order, and no other mark is stated.
#[test]
fn the_statement_marks_the_four_words_as_hook_words() {
    assert_eq!(WORDS, ["cheapest", "fastest", "least_busy", "usage"]);
    assert_eq!(STATEMENT.mark_words_len, 4);
    assert_eq!(STATEMENT.mark_words_len, MARKS.len());
    let stated: Vec<(u32, String)> = rendered().mark_words;
    let want: Vec<(u32, String)> = WORDS
        .iter()
        .map(|w| (MARK_WORD_HOOK, (*w).to_owned()))
        .collect();
    assert_eq!(stated, want);
}

/// The tail: an order gate (not a tap) that asks for no prompt and no user view.
#[test]
fn the_statement_tail_is_a_gate_with_no_prompt_and_no_user_grant() {
    assert!(!STATEMENT.kind_tail().is_null(), "the hook tail is stated");
    assert_eq!(TAIL.kind_class, CLASS_GATE);
    assert_eq!(TAIL.prompt_access, PROMPT_NO);
    assert_eq!(TAIL.user_access, USER_NO);
    assert_eq!(TAIL.infallible, 0);
    assert_eq!(TAIL.requested_signals_len, 0);
    assert_eq!(TAIL.routes_len, 0);
    assert_eq!(rendered().name, NAME);
}

/// The Statement states its alias rewrite (`module: ranking` names this plugin), once.
#[test]
fn the_statement_states_the_alias_rewrite() {
    use crate::ALIAS;
    assert_eq!(STATEMENT.rewrites_len, 1);
    assert_eq!(STATEMENT.rewrites_len, REWRITES.len());
    assert_eq!(REWRITES[0].class, REWRITE_ALIAS);
    let rewrites = rendered().rewrites;
    assert_eq!(rewrites.len(), 1);
    assert_eq!(rewrites[0].0, REWRITE_ALIAS);
    assert_eq!(rewrites[0].1, ALIAS);
}
