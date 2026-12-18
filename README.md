# busbar-hook-ranking

[![License: Apache-2.0](https://img.shields.io/badge/license-Apache--2.0-blue.svg)](LICENSE)
[![Busbar](https://img.shields.io/badge/busbar-1.6.0-0A66C2)](https://getbusbar.com)
[![Plugin kind](https://img.shields.io/badge/kind-hook-2ea043)](https://github.com/GetBusbar/busbar/blob/main/docs/plugins.md)

A `kind: hook` plugin that orders a pool's candidate routes by estimated cost, measured latency, free
concurrency or rate headroom, using only the signals core puts in the routing view (see
[What Busbar 1.6.0 supplies](#what-busbar-160-supplies)). Its canonical name is `busbar-hook-ranking` and its config alias is `ranking`.
It is **linked into the default Busbar 1.6.0 distribution**, and it can also be packaged as a signed plugin
tarball for core-only builds.

Each decision is synchronous and reads only the routing view that core supplies. The plugin performs no I/O,
names no endpoint, and reads no prompt, request body or caller identity.

## Installation

**Default build.** The plugin is linked into the default `busbar` 1.6.0 binary, so the bare strategy words
(`cheapest`, `fastest`, `least_busy`, `usage`) work in a pool's `hooks:` list with nothing installed and no
`plugins.enabled: true`.

**Core-only builds.** The dropped-in image is the release `cdylib` of the `busbar-hook-ranking-plugin` crate,
built with its `dropped-in` feature, which exports the single `busbar_plugin` symbol. Put the signed `.tar.gz`
in `plugins.dir` and enable plugins. Busbar opens a default instance only for bundled hook images, so a
dropped-in image also needs a top-level `hooks:` definition, named after anything but a strategy word, before
its words register:

```yaml
plugins:
  enabled: true
  dir: plugins

hooks:
  ranking:
    module: ranking
```

First-party tarballs are verified at load against the release seal. The ECDSA P-256 root keys compiled into
the `busbar` binary verify the keys document, which authorizes the P-256 release signer that signs the release
manifest. Use `busbar --list-plugins` to list the plugin directory from its manifests (it loads no plugin) and
`busbar --validate` to check a configuration. `hook-ranking/declares.json` states a contract ABI range of
exactly 2, but packaging drops that field, so a signed manifest never carries it.

## Strategy words

The plugin declares four strategy words (`D_WORD`) at `POINT_ROUTE`:

| word | orders by | candidate without the signal |
|---|---|---|
| `cheapest` | lowest estimated total cost from the view's cost recipe | unknown cost: ranked last |
| `fastest` | lowest measured latency | no latency sample (`C_HAS_LATENCY` clear): ranked last; unsampled candidates are not probed |
| `least_busy` | most free concurrency | n/a: the signal is always present |
| `usage` | the view's own order, with candidates that carry a rate headroom first | ranked after those carrying a headroom |

`usage` computes no order of its own. It moves candidates that carry a rate headroom ahead of those that
don't, and otherwise keeps the view's order.

The strategy is never a setting. When core selects one of these words for a pool, it adds the word as
`FACT_TEXT(S_ROUTING_POLICY)` to the `POINT_ROUTE` view it sends that word's hook. A configured hook named
after a word is not selected this way (see [Configuration](#configuration)), and its view has no such fact. The hook reads only the word stated
before the first candidate, which is where core writes it. If no candidate carries the strategy's signal, the
view has no word, or the word isn't one of the four, the hook abstains and the candidate order core
already built stands. That is the engine's weighted (SWRR) order, or a session-sticky order when the request
has affinity. `weighted` is the engine's built-in default order and is not a word of this plugin.

## Configuration

Name a strategy word as a bare name in a pool's `hooks:` list. Busbar opens one default instance of the
bundled plugin, with empty settings, and registers all four words against it. To pass settings, define a hook
instance with `module: ranking` under a name that is **not** one of the strategy words. A configured instance
registers all its declared words, whatever its name, and replaces the default instance for them:

```yaml
hooks:
  ranking-tuned:
    module: ranking
    settings:
      expected_units:
        input: 1200
        output: 400

pools:
  my-pool:
    hooks: [cheapest]
    members:
      - model: claude-opus
      - model: claude-sonnet
```

Don't name the instance after a word. A configured hook named `cheapest` and listed in a pool's `hooks:`
runs as an ordinary route gate. It suppresses strategy-word selection for that pool and receives the view
without the strategy fact, so the plugin abstains. Busbar does not refuse that configuration at boot.
`module:` accepts the canonical name `busbar-hook-ranking` or the alias `ranking`.

### Settings

| key | type | required / default | constraints |
|---|---|---|---|
| `expected_units` | object: class name → number | optional; default `{}` | Class names must be non-empty. Values must be finite and non-negative. `null` is refused. |

`expected_units` applies only to `cheapest`. Each named class replaces the expected units the view's cost term
carries for that class. Classes you omit keep the view's values, and an empty object uses the view's values
throughout. An empty or whitespace-only settings document is read as `{}`.

The following are refused with `R_CONFIG`, error `BUSBAR-busbar-hook-ranking-7150` (see
[docs/diagnostics.json](docs/diagnostics.json)), and the reason is included in the message:

- a settings document that is not a JSON object
- any unknown key
- an invalid `expected_units` map

On a reload or admin install, the previous instance keeps serving if the new settings are refused.

**Legacy `policy` key.** Older settings documents carried the strategy as `policy`. `open` accepts it but
drops it, and returns the canonical document without it in its `OPEN` answer. At boot, Busbar 1.6.0's
hook loader writes the canonical settings (without `policy`) back to `config.yaml` (a failed normalization
write keeps the authored file with a warning); a runtime apply or reload serves the canonical settings
without rewriting the file. The value must still be a string and one of the four words. Otherwise the
document is refused, so `"policy": "weighted"` is refused. See the
[1.6 migration guide](https://getbusbar.com/docs/migration-1-6/).

Settings are immutable for an opened instance. A configuration push is core's reconfigure: core merges it
into the stored settings, runs `check` (the same parse as `open`), and opens a new instance. The plugin has no
configure, checkpoint or version-ordering code of its own.

## Behavior

**Cost estimate (`cheapest`).** For each cost term, the cost is the term's card-priced routing price per unit
times its expected quantity. The quantity comes from the `expected_units` override for the term's class, or
from the term's own value if there is no override. The candidate's cost is the sum of its terms.

- Configured floating-point prices keep their original precision for routing. Exact integer billing is
  unchanged.
- Duplicate class terms stay separate, and each one uses the override.
- A missing recipe (no cost term), an unpriced term, or a price, quantity or total that is not finite and
  non-negative is an unknown cost, not a free one. Unknown costs sort last.
- An override of zero does not turn an unknown price into zero. An explicitly known zero price is valid.
- A candidate carries no price of its own; the recipe is the only source of routing cost.

These estimates are for routing only. They never change the rate card or billing.

**Ordering.** Ties break by ascending candidate `index`, independent of input order, so the answer is the same
on every call. Candidates without the signal stay reachable at the end, also in `index` order. `usage` keeps
the view's order within each group, and abstains when no candidate carries a rate headroom. An answer is `VERDICT` + `ORDER` (a preference of candidate indices, best first) or `Abstain`.

**Validation.** Every top-level record of the view is framed and decoded, and every candidate's parts are
walked, whichever word ranks it. If a record, a candidate, one of its parts or the strategy word does not
read, the call is refused with `R_INVALID` and no answer is written. A budget's payload is not walked, and
unrecognized records are skipped once framed. A call at any point other than `POINT_ROUTE` abstains.

**Hot path.** Up to 16 candidates are ordered on the stack. For `cheapest`, `fastest` and `least_busy`, a
larger pool spills to one heap buffer once a candidate carries a usable signal. The spill counts the remaining
candidates and replays the heads of any earlier candidates that had no signal. For `usage`, a pool above 16
candidates replays the view's tail when writing the order and allocates no heap buffer.

### What Busbar 1.6.0 supplies

On the 1.6.0 routing path, core builds every candidate with only the breaker flag set: no cost terms, no
latency or rate-headroom sample, and the same maximum free concurrency. On that path `cheapest`, `fastest`
and `usage` therefore abstain, and `least_busy` sees equal concurrency on every candidate and orders by
ascending `index`. A missing rate headroom means core sent none, not that no rate limit applies. The ranking
described above takes effect when core supplies these signals.

## Security

- **No egress, no data access.** The plugin dials, binds and opens nothing, and states no endpoint. It
  declares no `FB_*` facts, so it never sees prompts, bodies or caller identity. Its only Busbar dependency is
  `busbar-plugin-sdk`.
- **Memory safety.** Both crates are `#![forbid(unsafe_code)]`.
- **Fail-closed config.** Unknown keys, wrong types (including `null`) and non-finite or negative numbers are
  refused, never ignored.
- **Signed artifacts.** Dropped-in tarballs are verified at load against the release seal. Embedded ECDSA
  P-256 roots verify the keys document, which authorizes the P-256 release signer. See
  [verify.md](https://github.com/GetBusbar/busbar/blob/main/docs/verify.md) and
  [plugins.md](https://github.com/GetBusbar/busbar/blob/main/docs/plugins.md).

Report vulnerabilities as described in [SECURITY.md](SECURITY.md).

## Testing

- **Unit tests** cover ranking and settings parsing, including legacy `policy` conversion.
- **Wire golden tests** drive the plugin image through its real entries with hand-built views. These carry
  latency, rate headroom, varied concurrency and cost terms, none of which Busbar 1.6.0 core supplies (see
  [What Busbar 1.6.0 supplies](#what-busbar-160-supplies)), and the tests check each `VERDICT` + `ORDER` or
  abstain answer.
- **Manifest test** checks that `declares.json` states a contract ABI range of exactly 2.
- **Conformance run** (`testing/conformance/cases.toml`) runs the hook suite, the migration cases and the
  settings refusals against the built release image through the real loader.

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md).

## License

Apache-2.0. See [LICENSE](LICENSE).
