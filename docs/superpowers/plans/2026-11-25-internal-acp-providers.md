# Internal ACP Providers: Architecture and Verification Contract

**Status: fake-agent infrastructure development allowed; production provider enablement blocked on vendor verification.** This supersedes the public-launcher design in `2026-11-25-gw-agy-acp.md`. It is not evidence that CLI-backed HTTP requests work.

## Outcome

Normal gateway HTTP clients can select `agy-cli` or `kiro-cli`; gw talks to the official CLI over ACP internally. Only the tools supplied by the HTTP caller are available. The caller approves and executes tools. No gateway-authored system prompt, account rotation, silent feature loss, or implicit tool execution.

Existing `antigravity` and `kiro` direct providers remain unchanged. Existing local CLI registries and model-provider credentials remain distinct. No credential imports, deployment, automatic installation, or live AGY/Gemini calls during development verification. Preserve existing WIP in connect.rs, ui.rs and providers/anthropic.rs.

## Blocking vendor gate

Before enabling either production adapter, establish a documented, release-specific way to disable every native execution tool while allowing a session-supplied MCP server. Approval/trust flags are not tool removal. Prompt instructions are not enforcement. Filesystem proxy capabilities alone do not prove an agent cannot access the filesystem directly.

Evidence so far: AGY offline initialize succeeds, protocol 1; it does not advertise systemPrompt. Kiro exposes `acp`, but a disposable network-disabled initialize exits without a response. Kiro `--trust-tools` and `--trust-all-tools` describe permission approvals, not an execution-tool allowlist. No caller-tools-only configuration has been runtime-verified for either installed CLI. Kiro's vendor configuration reference documents a `tools` visibility allowlist distinct from permissions: `tools: ["@gw-caller"]` excludes built-in selectors, and `includeMcpJson: false` excludes ambient workspace/global MCP configuration. Source: https://kiro.dev/docs/custom-agents/configuration-reference/ (read in browser). This supplies a documented candidate restriction, correcting the earlier implication that only trust flags existed. The installed CLI's `agent validate --path` refuses a disposable candidate while signed out; runtime enforcement remains unverified, not disproven. No user credentials or login were used. AGY still lacks verified equivalent evidence.

Required evidence: vendor reference and installed version; exact configuration; a fake MCP caller tool is discoverable/callable; native shell, filesystem and undeclared MCP tools are unavailable, not simply auto-approved or denied after execution. If unavailable, stop and report the missing vendor support. Do not register a disabled-looking provider that secretly uses a different execution model.

The gate must remain effective at runtime, not merely pass once during setup. Record a supported executable version/digest and the effective tool policy. Establish precedence of CLI flags, user/workspace settings, custom agents, plugins, inherited environment and auto-updates. Run in an isolated, controlled configuration while preserving the caller's workspace semantics; if ambient configuration cannot be excluded or safely validated, fail closed. Do not assume a working-directory change or a prompt is enforcement. Revalidation is required after executable/policy changes and before admitting a new conversation. If tools can be introduced after session creation, enforce the restriction dynamically or reject that vendor mode. No arbitrary fallback to a newly discovered executable.

## Integration boundaries

### Provider admission and unified UX

`gw setup` offers official CLI installation only with attended consent. Kiro installer URL is `https://cli.kiro.dev/install`; AGY installer URL is `https://antigravity.google/cli/install.sh`. Fetch successfully to a private file before executing; never pipe a failed download to a shell.

`gw login <cli-provider> <label>` launches official sign-in in a private profile. Existing account list/remove surface profile references marked CLI-backed; never store vendor OAuth material in gw credentials. Deletion must not purge vendor state implicitly. Existing local-only compatibility commands remain hidden until no callers require them. Do not call their process-exiting supervisor inside the daemon.

Do not infer available models from direct-provider catalogs or CLI help. Use documented capability/model discovery, validate explicit selections and fail clearly if discovery is unsupported.

### Request capability gate

Validation has three stages: static shape/security checks before child creation; negotiated capabilities after ACP initialize; session/model/tool-policy checks after session creation but before submitting a prompt. Capability discovery must never send a model prompt. Unsupported requests stop and clean up any provisional session. Preserve user messages and supported content. Never synthesize a system prompt. Caller system/developer instructions require negotiated vendor support; otherwise return an explicit unsupported-feature error. Validate tools, tool_choice, parallel calls, structured output, generation limits and multimodal content individually; reject unsupported semantics. Do not flatten tool histories into user text.

### Owned execution

Add a dedicated `gw/src/acp/` subsystem rather than putting mutable execution inside an HTTP provider adapter or the global MCP gateway. Distinguish three owned objects:

- **Conversation:** opaque random ID, authenticated principal, fixed provider/profile and ACP session, validated transcript cursor, effective policy/version, and idle/absolute expiry. It can survive several completed generations, but is not implicitly resumable from transcript text alone.
- **Generation:** exactly one accepted user turn/prompt within a conversation, immutable tool schema snapshot, prompt deadline, output and delivery status. States: `Starting -> Running -> WaitingForTools -> Running -> Completed`; every active state can become `Cancelled`, `Failed` or `UnknownOutcome`.
- **Tool invocation:** opaque caller-facing ID mapped to one pending MCP request, arguments, result digest/acceptance status, delivery status and deadline. Observation does not equal execution or delivery.

Conversations move `Creating -> Idle -> Generating -> Idle`, or become terminal `Closed/Expired/Failed`. A completed generation does not complete its conversation. Serialize all transitions and allow at most one generation at a time per conversation. A cancelled/ambiguous generation closes its conversation initially; do not reuse possibly inconsistent agent context.

Start with fresh supported conversations only. Reject imported histories containing tool activity or other semantics that cannot be reconstructed without execution; never replay historical tools. Subsequent user turns require an authenticated opaque conversation identifier transported through a tested, client-supported protocol mechanism. Tool IDs identify pending generations only and do not solve post-answer conversation correlation. If an inbound client cannot retain conversation identity, report that multi-turn mode unsupported; do not silently infer identity from transcript hashes or restart/replay history. Map this separately for each supported inbound protocol before advertising compatibility.

Serialize state transitions. No cache key, body hash, User-Agent or client-provided session label is authority. Namespace execution IDs and tool IDs to the authorized caller. A gateway with one shared API key cannot isolate different harnesses using that key: require distinct principals for cross-client guarantees, or explicitly document the shared identity boundary.

### Caller-tool MCP bridge

Use a separate execution-scoped MCP endpoint/transport, never the global `/mcp` tool inventory. Advertise only the validated caller schemas; maintain reversible tool name mapping. Give the official CLI an execution-specific credential and no access to unrelated tools. Revoke it at completion/cancellation. Do not persist prompts, MCP credentials or tool results in diagnostics.

When the CLI calls an exposed tool, retain its MCP request, emit a normal provider-protocol tool_call and mark the generation WaitingForTools. This does not suspend the CLI process or automatically pause its ACP prompt deadline. The outer harness executes it. On the next HTTP request, match every tool result to its caller-bound pending invocation and complete the original MCP response. Tool errors are tool results, not a reason to rerun the agent. Handle batches only when the vendor and outer protocol support them.

For each supported CLI release, verify experimentally whether a prompt can remain active with an unanswered MCP call, whether it issues concurrent work, its ACP/MCP deadlines, progress handling, and cancellation while waiting. Set the caller-tool deadline below the shortest verified CLI/transport deadline with a documented margin. A caller approval wait does not extend an absolute generation deadline. If no usable bounded wait is supported, do not advertise the bridge. Start with serial tool calls; reject requested parallel semantics unless tested. Additional unadvertised concurrent requests are a protocol failure and cancel the generation. If the CLI times out/exits while waiting, expire the invocation, close the conversation, and reject a late result without starting another agent.

A tool notification from ACP is observational and must never itself become a second independently executable tool call. Only a request arriving through this bridge produces a caller tool_call.

### Continuation transport

Do not require a new header from existing clients without proving they echo it. Define and test protocol-specific round trips first: correlate pending opaque tool-call IDs carried in standard tool results to an execution; bind to authenticated principal; compare continued transcript/tool-schema expectations; reject missing, foreign, duplicate, expired or conflicting results. Responses API previous_response_id and chat/messages tool-result histories need separate adapters, not assumed equivalence.

Guarantee at-most-once result acceptance and generation resumption within one running gateway instance, not exactly-once execution of external tools. Atomically transition a pending invocation before delivering its result to MCP. A repeated identical result may receive a cached acknowledgement/final response but must never resume twice; a conflicting duplicate is an error. Keep bounded tombstones for accepted/expired invocation IDs for the supported retry window; clients must not rely on them after restart. If the result was accepted but MCP delivery or response delivery is ambiguous, mark UnknownOutcome and close the conversation rather than retrying execution. If a tool may have executed but its result never arrived, also surface unknown outcome; never reissue the tool automatically. Only the caller/tool service can provide durable side-effect idempotency. Bound suspended executions and result size. An ambiguous continuation fails explicitly rather than starting a new conversation. Define restart behavior as expired execution unless durable recovery is deliberately implemented.

### Retry, cancellation and resources

Provider outcome must carry execution-started/non-replayable state, independent of whether an HTTP byte has been emitted. Existing account/combo retry loops must not replay after execution may have begun. No provider/account switch on a suspended continuation.

Maintain cancellation handles from HTTP stream through ACP session, bridge and child process tree. Disconnect during active generation cancels; a completed HTTP tool-call response intentionally retains only the bounded WaitingForTools execution until its deadline. Invalid/foreign requests do not cancel another caller's execution. Deny pending permission requests by default; denial is not a substitute for native tool removal.

Subprocess supervisor stays out of the daemon process. Bound stdout frames, pending requests, stderr handling, bridge calls, per-principal execution counts and idle/absolute deadlines. Termination retains the profile lock through teardown. Initially allow one live conversation per profile and retain its exclusive lock across generations and tool waits. A second conversation receives an explicit busy response (no queue and no account substitution). Conversation idle expiry, including Idle after an answer, releases the lock only after cancelling/reaping the agent. Choose finite configured idle and absolute limits and expose expiry/busy diagnostics without prompt contents. Do not release the lock while retaining a resumable vendor session. Concurrent conversations require separate release-specific vendor state-safety verification and are out of the initial scope. Revocation and shutdown cancel/reap active executions and reject new continuations.

## Implementation order (infrastructure before the production gate)

1. Add fake-agent tests that fail for capability violations, foreign/duplicate results, pending request bounds, conversation/generation/invocation transitions, post-answer user turns, unknown outcomes and expiry. Implement execution ownership without production provider registration.
2. Implement execution-scoped fake MCP tool exposure and standard HTTP tool-result continuation for one inbound protocol. Prove prompt -> caller tool_call -> result -> resumed final answer, with no native execution and no global tools.
3. Integrate provider request validation, non-replayable errors, profile references and stream cancellation for one verified CLI. Test with fake upstreams and an isolated gateway instance. Only enable after the exact vendor path is verified within approved live-call constraints.
4. Add the other inbound protocols with protocol-specific continuation tests. Then add the second CLI using its own verified configuration and capability checks; do not assume vendor equivalence.
5. Wire unified setup/login/account UX without changing unrelated model-provider behavior. Remove unreachable code created by the integration, retain compatibility intentionally, and update minimal usage docs.

Each implementation slice: failing focused regression first, minimal implementation, focused tests, read-only review, then a separate Conventional Commit containing no pre-existing WIP. Before final completion run cargo fmt --check, pinned Rust 1.95 cargo clippy --all-targets -- -D warnings, cargo test and release build; test the built binary against an isolated fake ACP client/server path. Do not claim authenticated vendor or real-harness operation from fake-agent tests.

## End-to-end acceptance matrix

- Exact caller-tool schema is exposed; undeclared/native tools cannot run; permission denial round-trips without auto-approval.
- User request -> tool_call -> caller result -> final answer for each supported inbound protocol; static invalid requests reject before spawn and negotiated unsupported features reject before any prompt.
- Parallel/batched calls, duplicate/conflicting/missing results, schema changes and foreign principal/tool IDs fail or achieve at-most-once result acceptance/resumption as specified; ambiguous external effects remain unknown rather than replayed.
- Disconnect, idle expiry, startup cancellation, vendor hang, malformed/oversized frames, gateway shutdown and supervisor death leave no child or unprotected profile workload.
- Quota/network failures before start can follow existing retry policy; any possibly started execution cannot fail over/replay.
- Multi-turn conversations retain context without replay; unsupported history/identity mechanisms reject explicitly. A second conversation on a locked profile reports busy; idle and absolute expiry release resources.
- Caller approval waits within the verified CLI deadline work; CLI timeout before result rejects late continuation. Accepted-result delivery ambiguity never reruns a tool or prompt.
- Binary upgrades, workspace/custom-agent policy changes, injected environment and additional tool registrations cannot bypass caller-tools-only restrictions; unsupported effective policy blocks before prompt submission.
- Existing direct providers, global MCP access policies, profile registries and credential permissions remain unchanged.

## Blocked stop condition

If native-tool restrictions or continuation/capability behavior cannot be established, do not ship the production provider. Report tested command/version/capabilities, unavailable evidence, and exact vendor documentation/configuration or approved verification access needed. Infrastructure tests alone do not satisfy this gate.
