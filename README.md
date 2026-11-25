# LLM gateway

One local proxy for every LLM client and provider. Clients point at one base URL
with one key; `gw` routes each request to a provider, pools accounts, fails over,
and trims tokens without changing the client.

Rust, single binary, about 4 MB RAM idle.

## Install

```sh
nix run github:Creator54/llm-gateway/rust-gateway -- --help
```

Or add the flake and run the service:

```nix
imports = [ inputs.llm-gateway.nixosModules.default ];
services.llm-gateway = {
  enable = true;
  apiKeyFile = "/run/secrets/llm-gateway-key";
  port = 10204;
};
```

The key file must be absolute and outside the Nix store; the unit copies it with
owner-only permissions at start.

## Use

```sh
gw login anthropic              # browser or device flow, stores the account
gw login openai --device        # ChatGPT subscription (Codex backend)
gw login openai-api --key       # OpenAI platform API key, billed per token
gw login gemini-api --key        # Google Gemini API key, billed per token
gw account list
gw serve                        # or the systemd unit
```

Connect a client. Each command writes only a base URL and a key:

```sh
gw connect pi | opencode | claude | codex
gw disconnect codex
```

`gw status` shows which agents point at the gateway.

`openai` and `openai-api` are separate providers: `openai` rides a ChatGPT login, while
`openai-api` calls `api.openai.com/v1` with a platform key (`openai-api/gpt-5.5`).
`gemini-api` is the same shape for Google: a pay-per-token key against
`generativelanguage.googleapis.com/v1beta` (`gemini-api/gemini-2.0-flash`).
`gw models --refresh` lists the models a key can use.

## Official Antigravity CLI profiles: agy-cli (Linux)

```sh
gw agy-cli install                 # optional official installer; attended confirmation required
gw agy-cli setup                   # reuses the existing agy-profile v1 registry
# Explicitly recover after moving/replacing the executable:
# gw agy-cli setup --binary /absolute/path/to/agy
gw agy-cli list
gw agy-cli add agy6                # fresh profile; no account credentials copied
gw agy-cli run agy6                # sign in using the official CLI
gw agy-cli doctor --acp            # disposable, network-disabled ACP initialize check
gw agy-cli launcher agy6 --json     # absolute command + argv for an ACP-capable client
gw agy-cli acp agy6                # protocol-only stdio launcher
```

`gw agy-cli` is the official CLI/ACP integration; `gw agy` remains a compatibility
alias. The existing direct `antigravity` provider and its gateway accounts are
separate and unchanged; matching profile labels do not link their credentials.

`gw setup` offers this separately on an interactive terminal; `--yes`, `--dry-run`
and unattended setup never install or enable AGY. Profiles stay in
`~/.config/agy-profiles/profiles.json`, not gateway provider credentials; `--config`
and `GW_CONFIG` do not relocate them. Existing custom profile roots are preserved. `sync` never changes the recorded
executable; use `setup --binary PATH` to explicitly select a replacement.
`enable`, `disable`, `sync`, `status`, `remove` and `restore` manage the same registry;
removal archives state without purging it. No legacy alias links are changed.

The launcher requires Linux user/mount/PID namespaces and `unshare`. One explicitly
selected profile runs at a time per account; busy profiles fail without fallback.
Telemetry is disabled with `GEMINI_TELEMETRY_ENABLED=false`; inherited telemetry
output settings are removed, without modifying existing profile files. Profile
isolation is not a workspace security sandbox: the ACP client owns tool approvals.

Register the JSON command/argv manually in a client that supports external ACP
agents; existing `gw connect` model settings are unrelated. Real harness registration,
login and inference are not verified by `doctor`. This does not expose AGY as an HTTP
model, rotate accounts, or guarantee account standing. The legacy Antigravity model
provider is unchanged.

Use only one manager during mutations. An interrupted archive/restore retains a
private `.gw-recovery.json` beside the registry and blocks further launches/edits:
stop both managers, compare the journal source/target with `profiles.json`, and
reconcile the existing state before removing that record. Never delete profile state
to clear this guard. Original `agy-profile` remains usable after normal operations;
new profiles do not automatically get `agyN` shell aliases.

## Official Kiro CLI profiles (Linux)

```sh
gw kiro-cli setup                     # discover installed official CLI
gw kiro-cli setup --binary /path/to/kiro-cli
gw kiro-cli add work                  # fresh isolated HOME/XDG state
gw kiro-cli run work -- login         # official login, explicitly requested
gw kiro-cli acp work                  # official `kiro-cli acp`, protocol-only stdio
gw kiro-cli launcher work --json      # command + argv for an ACP client
gw kiro-cli doctor --acp              # bounded offline initialize probe
```

Uses `~/.config/kiro-cli-profiles/profiles.json`, separate from the direct `kiro`
provider and its accounts. List/status, enable/disable, sync, archive/restore and
explicit executable replacement follow the AGY CLI commands. Existing Kiro login,
configuration and gateway credentials are not imported. Install the official CLI
following <https://kiro.dev/docs/cli/installation/>; `gw kiro-cli install` only
prints guidance and does not execute an installer. Interactive `gw setup` offers
Kiro profile setup; unattended setup does not enable it.

Each profile has its own HOME/XDG paths, telemetry disabled and automatic agent
configuration upgrades disabled. Inherited AWS credential selectors are removed;
profiles must sign in independently. No engine/model or trust-tools flags are forced:
V2/V3 behavior remains the installed CLI's responsibility. This is state separation,
not a workspace security sandbox. Native Kiro logs may still contain session data.
The offline probe may fail when that CLI release requires authentication or network;
it never signs in or sends prompts. Real harness registration and authenticated ACP
sessions are not verified by local profile tests.

## Models and routing

| Model string | Meaning |
|---|---|
| `provider/model` | that provider |
| `provider@account/model` | a named account |
| `combo/<name>` | a named chain of targets, see Combos below |
| `auto[/profile]` | pick by profile |

Failover happens before the first byte reaches the client. A quota or 429 cools
that account for the server's `Retry-After`, then the next account or combo entry
is tried.

## Metrics

`GET /metrics` on the same port, behind the gateway key, Prometheus format.
`gw status [--since 7d] [--refresh] [--json]` shows connected agents, accounts,
usage with its equivalent list-price cost, and subscription quota. Usage comes from the
local database, so it works while the server is down. Quota is cached for five minutes
and refetched once a window resets; `--refresh` forces a fetch.

## Token efficiency

On by default: stable prefixes, session stickiness, cache markers, stripping
changing sections, cache-break detection, local `/v1/models` and `count_tokens`.
Every transform is deterministic, fail-open, and switchable. `profile = "parity"`
turns all of them off; only the edits an upstream requires (such as the bare
model id) remain.

## Development

```sh
just check          # fmt, test, clippy
bench/mem.sh        # RAM under streaming load
```

Provider wire contracts are in `docs/provider-specs/`.

## Combos

A combo is a named list of `provider/model` targets that clients use as `combo/<name>`.
Strategies: `failover` (listed order), `round_robin` (`*N` weights new sessions),
`cheapest` (by list price) and `quota_aware` (most subscription quota left first).

```
gw combo set fast quota_aware antigravity/gemini-3.8-flash kiro/claude-haiku-4.5 openai/gpt-6-luna
gw combo list
gw combo rm fast
```

`set` creates the combo or replaces its targets, keeps the rest of `config.toml` as written, and
refuses edits the gateway could not load. Restart `gw serve` to apply a change.
