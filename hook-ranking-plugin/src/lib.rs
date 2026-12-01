// SPDX-License-Identifier: Apache-2.0
// Copyright (C) 2026 Busbar Inc and contributors

//! The `ranking` hook as a droppable busbar plugin: the `cdylib` a signed tarball carries (`kind: hook`,
//! identity `busbar-hook-ranking`, former name `ranking`, strategy words `cheapest`, `fastest`, `least_busy`,
//! `usage`). It re-exports the logic crate's header and, built with the `dropped-in` feature, exports it as
//! this image's ONE symbol, `busbar_plugin`, with `busbar_plugin_sdk::export!`.

#![forbid(unsafe_code)]
#![doc(test(attr(forbid(unsafe_code))))]

pub use busbar_hook_ranking::PLUGIN;

#[cfg(feature = "dropped-in")]
busbar_plugin_sdk::export!(busbar_hook_ranking::PLUGIN);
