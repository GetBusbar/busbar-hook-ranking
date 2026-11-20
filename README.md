<!-- fleet:header:begin (rendered by `busbar-release plugin heal` from example-private/busbar-release template/ and busbar's plugins.yaml; edit it there) -->
# busbar-hook-ranking

First-party signed kind:hook plugin cdylib: the ranking hook, packaged as a droppable busbar plugin. Drop the signed tarball into plugins/.

| kind | alias | crate | busbar | license |
|---|---|---|---|---|
| `hook` | `ranking` | `busbar-hook-ranking-plugin` | 1.6.0 (pinned in `.busbar-ref`) | Apache-2.0 |

<!-- fleet:header:end -->

## What it is for

Ranks candidate routes by cost, measured latency, free concurrency or rate headroom. Each decision
is synchronous and reads only the routing view core supplies; it performs no I/O and reads no prompt
or caller identity.

## Strategy words

The hook declares four strategy words (`D_WORD`, at `POINT_ROUTE`): `cheapest` (lowest estimated total
cost), `fastest` (lowest measured latency), `least_busy` (most free concurrency) and `usage` (the view's own
order, the candidates carrying the rate headroom first: core sends one headroom, the caller's for the candidate set,
on every candidate, so there is nothing to order by). A hook binding that names one of them as its ranking
strategy is served by this hook, and each of its
`POINT_ROUTE` views carries the word as `FACT_TEXT(S_ROUTING_POLICY)`. The strategy is never a setting. A
candidate without the signal (its `C_HAS_*` bit is clear) is ranked last; when no candidate has it, the hook
abstains and the engine's default SWRR order applies. `weighted` belongs to the engine's default order and is
not a word of this plugin.

## Config

Configured under the `ranking` module name (or `busbar-hook-ranking`). The one setting is optional:

```json
{"expected_units": {"work": 10}}
```

| key | type | meaning |
|---|---|---|
| `expected_units` | object, optional | Maps non-empty opaque billable class names to finite non-negative expected quantities. Each named value replaces the expected units the view's cost term carries for that class, for `cheapest`; omitted classes keep the view's values. An empty object uses the view's values. |

A 1.5.5 settings document also carried `policy`. `open` accepts it (the word must still be one of the four),
drops it, and returns the canonical document without it, which core writes back. A document that is not a
JSON object, a `policy` that is not a string or not one of the four words, an invalid `expected_units` map
and any other key are refused in words (REFUSED `R_CONFIG`, error number 7150, see
[docs/diagnostics.json](docs/diagnostics.json)). An empty document is read as `{}`. A pushed configuration is
core's reconfigure: core merges it into the stored settings, runs `check` and opens a new instance; there is no
configure, checkpoint or version-ordering code in this plugin.

For a cost recipe, `cheapest` sums each term's card-priced routing price per unit times its selected expected
quantity. Configured floating prices retain their original precision for routing; exact integer billing is
unchanged. Duplicate class terms remain separate and each uses the override. Empty, malformed, overflowed or
unknown-price estimates sort last; an override of zero does not turn an unknown price into zero. An explicitly
known zero price remains valid. A missing recipe is unknown, even when a candidate carries a scalar cost
figure. Only the recipe supplies routing cost. These estimates do not alter billing or the rate card.

Ties use ascending candidate `index`, independent of input order. Missing signals stay reachable at the end,
also in `index` order; `fastest` does not probe unsampled candidates. `usage` keeps the view's order within
each group, and abstains when no candidate carries a rate headroom (no rate limit applies).

A view is read once and validated as it is read, whichever word ranks it: a frame, a candidate, a cost term
or a strategy word that does not read is refused (REFUSED `R_INVALID`) and nothing is answered. The strategy
word is the one stated before the first candidate, where core writes it.

The plugin states no endpoint (it dials and opens nothing).

## Build

The dropped-in artifact is the release cdylib of `busbar-hook-ranking-plugin` with the `dropped-in` feature;
CI builds it in its own step with no dev units.

## Tests

CI runs the ranking and wire tests (a view built the way core builds it is ranked and answered as `VERDICT` +
`ORDER`), the settings and 1.5.5 conversion tests, and the SDK's conformance suites
(`busbar_plugin_test::suites::hook` and `suites::migrate`) over the linked plugin. CI exports the absolute path
of the release cdylib as `BUSBAR_PLUGIN_CDYLIB` so the same suites admit the shipped image; a missing library
fails the tests. No test uses `unsafe`: tests drive the plugin through `busbar-plugin-test` only (R131,
`tests/abi_scan.rs`).

## License

Apache-2.0. See [LICENSE](LICENSE).
