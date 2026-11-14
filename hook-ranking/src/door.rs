// SPDX-License-Identifier: Apache-2.0
// Copyright (C) 2026 Busbar Inc and contributors

//! THE DOOR: the ranking hook on the hook kind's memory ABI (`hook_door!`), on the SDK's safe
//! surface. No `unsafe` here.
//!
//! * `open` reads a `policy` from [`crate::WORDS`] and an optional `expected_units` map keyed by
//!   opaque billing class. Other keys, a non-object document, a non-string policy or an invalid
//!   `expected_units` map (including one too large for the complete configure checkpoint) refuse
//!   in words, as does an unknown word. An empty document is `{}`, so
//!   it refuses as a missing policy.
//! * `configure` validates the pushed map in `open`'s grammar (with `policy` optional) before
//!   comparing versions: a map this hook refuses is a NACK, even when stale, whose reason is
//!   written to its log under [`CONFIGURE_REFUSED`]. A valid version older than the last applied
//!   version is acknowledged without being applied. Equal or newer valid pushes commit on ack:
//!   absent fields retain their live values; a policy/profile update becomes live together. An
//!   empty `expected_units` object restores plane defaults. Every acknowledged push returns the
//!   complete configuration checkpoint. The SDK refuses a non-object push before calling this
//!   hook, without its diagnostic.
//! * `decide` ranks the view's candidates by the live strategy (`cheapest` with the live
//!   expected-units profile). It reads no prompt and no caller (the Statement's tail asks for
//!   none) and never pends: no need is declared.
//! * `transform` / `notify` / `status` / `describe` are the SDK's defaults.
//!
//! The Statement claims the strategy words ([`crate::WORDS`]) as hook word marks.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::task::Poll;

use busbar_contract::abi::hook::{Tail, CLASS_GATE, PROMPT_NO, USER_NO};
use busbar_contract::abi::mechanism::door::{MarkWord, Rewrite, Statement, MARK_WORD_HOOK};
use busbar_contract::abi::sdk::door::{abi_str, alias, statement};
use busbar_contract::abi::sdk::exchange::Op;
use busbar_contract::abi::sdk::hook::{
    statement_with_tail, tail, ConfigureCheckpoint, Decoded, Hook, Verdict,
};

use crate::settings::Configuration;
pub use crate::settings::Open;
use crate::{rank_with_expected_units, ALIAS, NAME, WORDS};

/// How many ops one instance holds in flight; the host clamps. Ranking is CPU-only.
pub const MAX_INFLIGHT: u32 = 64;

/// An order gate that reads neither the prompt nor the caller.
const TAIL: &Tail = &tail(CLASS_GATE, PROMPT_NO, USER_NO);

const fn word(w: &'static str) -> MarkWord {
    MarkWord {
        class: MARK_WORD_HOOK,
        _reserved: 0,
        word: abi_str(w),
    }
}

/// The hook words, one mark each: built from [`WORDS`] by mapping, so a word added there is claimed
/// here (and `rank` must answer it: `rank_knows_its_words_and_no_others` iterates [`WORDS`]).
const fn marks() -> [MarkWord; WORDS.len()] {
    let mut out = [word(WORDS[0]); WORDS.len()];
    let mut i = 1;
    while i < WORDS.len() {
        out[i] = word(WORDS[i]);
        i += 1;
    }
    out
}

const MARKS: &[MarkWord] = &marks();

/// The module name an operator writes, as the alias the registry holds beside [`NAME`].
const REWRITES: &[Rewrite] = &[alias(ALIAS)];

/// The catalogue code a refused `configure` is raised under (declared in `declares.json`).
pub const CONFIGURE_REFUSED: &str = "BUSBAR-7150";

busbar_contract::statement_extensions!(
    EXTENSIONS: [
        (
            busbar_contract::abi::mechanism::extensions::EXT_DECLARES,
            include_bytes!("../declares.json")
        ),
    ]
);

/// The Statement: name, version, the hook tail, the alias and the claimed [`WORDS`].
pub const STATEMENT: Statement = Statement {
    settings_schema: busbar_contract::abi::mechanism::call::Blob::json(include_bytes!(
        "../settings.schema.json"
    )),
    extensions: EXTENSIONS,
    rewrites: REWRITES.as_ptr(),
    rewrites_len: REWRITES.len(),
    mark_words: MARKS.as_ptr(),
    mark_words_len: MARKS.len(),
    ..statement_with_tail(
        statement(NAME, env!("CARGO_PKG_VERSION"), MAX_INFLIGHT),
        TAIL,
    )
};

/// One opened ranking: its strategy index and the last applied version with its immutable
/// expected-units profile. Cheapest snapshots strategy and profile under the configure mutex,
/// then releases it before sorting; other strategies read only the atomic index. No logging or
/// foreign call runs under this mutex.
#[derive(Debug)]
pub struct Ranking(pub(crate) AtomicUsize, pub(crate) Mutex<Configuration>);

impl Ranking {
    fn word(&self) -> &'static str {
        WORDS[self.0.load(Ordering::Acquire)]
    }
}

impl Hook for Ranking {
    fn decide(
        &self,
        view: &Decoded<'_>,
        _: &Op<'_, busbar_contract::plugin::markers::HookKind>,
    ) -> Poll<Verdict> {
        let word = self.word();
        if word != crate::POLICY_NAME_CHEAPEST {
            return Poll::Ready(crate::rank(word, &view.candidates).unwrap_or(Verdict::Abstain));
        }
        let (word, expected_units) = {
            let applied = self.1.lock().unwrap_or_else(|e| e.into_inner());
            (self.word(), Arc::clone(&applied.expected_units))
        };
        Poll::Ready(
            rank_with_expected_units(word, &view.candidates, &expected_units)
                .unwrap_or(Verdict::Abstain),
        )
    }

    fn configure(&self, settings: &crate::settings::Settings, version: u64) -> Result<(), String> {
        self.apply_configuration(settings, version).map(|_| ())
    }

    fn configure_checkpoint(
        &self,
        settings: &crate::settings::Settings,
        version: u64,
    ) -> Result<Option<ConfigureCheckpoint>, String> {
        self.apply_configuration(settings, version).map(Some)
    }
}

busbar_contract::hook_door! {
    open: Open,
    statement: STATEMENT,
}

#[cfg(test)]
#[path = "tests/door_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "tests/settings_schema_tests.rs"]
mod settings_schema_tests;
