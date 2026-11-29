# AllyH MCP v2 Roadmap — Skills over MCP, Tasks, Elicitation & File Uploads

> **Reference:** Anthropic — [*Skills over MCP, Tasks and More*](https://claude.com/resources/articles/skills-over-mcp-tasks-and-more) (Nov 2026) and the 2025–2026 Model Context Protocol extension specifications (`io.modelcontextprotocol/skills`, `io.modelcontextprotocol/tasks`, `elicitation/create`, `io.modelcontextprotocol/files`).
>
> **Current Baseline (`v0.8.0`):** AllyH already ships a dual-mode MCP stack ([`mcp_client.rs`](crates/allyh-tools/src/mcp_client.rs) & [`mcp_server.rs`](crates/allyh-core/src/mcp_server.rs)) negotiating protocol `2025-03-26` over stdio and Streamable HTTP/SSE, with 12 annotated server tools and conservative `ControlGate` enforcement on external tools. However, it is currently **request-response only** (no server-initiated requests/notifications), lacks MCP `resources/*` and `skills/*` extensions, blocks synchronously with a 15-second timeout per tool call, and has no mid-call elicitation or out-of-band file transfer.

This roadmap upgrades AllyH's MCP Client and `allyh mcp serve` Server from passive synchronous tool adapters into **autonomous, bidirectional, progressive-disclosure agent partners**, while preserving AllyH's core invariants: *zero repository pollution, cache-stable preamble prefixes, strict Control Gate / CommandPolicyGate enforcement, and out-of-tree LanceDB state*.

---

## Strategic Pillars (Mapping Anthropic's Announcement to AllyH)

| Priority | MCP Feature Pillar | Protocol Extension / Primitives | Why It Multiplies AllyH's Value |
| :--- | :--- | :--- | :--- |
| **P0** | **Bidirectional Protocol & Resources Core** | `2025-11-25` / `2026-07-28`, `capabilities.extensions`, `resources/list`, `resources/read`, server-initiated RPC & notifications | Foundational transport upgrade required by Skills, Tasks, and Elicitation on both stdio and Streamable HTTP/SSE. |
| **P0** | **Dual-Mode Skills over MCP** | `io.modelcontextprotocol/skills`, `skills/list`, `skills/get`, `skill://<slug>/SKILL.md`, `PreSkillShellCommand` hook | Publishes AllyH's LanceDB skills natively to Claude Code / Cursor / Zed *and* consumes remote vendor skills with zero-bloat progressive disclosure inside AllyH's cache-stable prefix. |
| **P1** | **Dual-Mode Async MCP Tasks** | `io.modelcontextprotocol/tasks`, `tasks/get`, `tasks/update`, `tasks/cancel`, `tasks/result` (compat), `notifications/tasks/status` | Unblocks AllyH's 60 FPS TUI and external hosts during long-running operations (monorepo test suites, SIM evolution, cloud deploys, CI audits) with durable handles (`working`, `input_required`, `completed`, `failed`, `cancelled`). |
| **P1** | **Dual-Mode Mid-Call Elicitation** | `elicitation/create` (`mode: "form"` with `requestedSchema` & `mode: "url"`), `accept` / `decline` / `cancel` | Lets external servers pause mid-call for structured inputs or OAuth/cost confirmation inside AllyH's TUI, and lets `allyh mcp serve` elicit host sign-off before destructive/pinned-memory overrides. |
| **P2** | **Out-of-Band File Uploads** | `io.modelcontextprotocol/files` (inline threshold + out-of-band upload/download targets via `_meta`) | Passes heavy files (PDFs, logs, SARIF reports, spreadsheets, SIM ledgers) directly between client and server without bloating LLM context or breaking prompt-cache hit ratios. |

---

## Milestone 1: Protocol Negotiation, Resources & Bidirectional Transport (`v0.9.0`)

**Goal:** Upgrade AllyH's MCP transport and handshake layer so both client and server support modern MCP capability/extension negotiation, core `resources/*` primitives, and **bidirectional JSON-RPC 2.0** (server-initiated requests and asynchronous notifications).

### 1.1 Protocol Revision & Extension Negotiation (`allyh-tools`, `allyh-core`)
- [ ] **Multi-revision protocol handshake (`crates/allyh-tools/src/mcp_client.rs`, `crates/allyh-core/src/mcp_server.rs`):**
  - [ ] Upgrade default negotiated `MCP_PROTOCOL_VERSION` to `"2026-07-28"` with automatic fallback support for `"2025-11-25"` and `"2025-03-26"` peers.
  - [ ] Introduce typed `McpCapabilities` and `McpExtensions` structs parsing and advertising `resources`, `tools`, `elicitation` (`form` / `url`), and `capabilities.extensions` (`io.modelcontextprotocol/skills`, `io.modelcontextprotocol/tasks`, `io.modelcontextprotocol/files`).
  - [ ] Surface negotiated protocol version and enabled extensions in `McpServerStatus` (`/mcp status` and `allyh mcp status --json`).

### 1.2 Bidirectional JSON-RPC 2.0 Dispatch (`allyh-tools`, `allyh-core`)
- [ ] **Server-initiated message router in `StdioMcpTransport` (`crates/allyh-tools/src/mcp_client.rs`):**
  - [ ] Distinguish incoming JSON-RPC **responses** (matching pending client `id`), **notifications** (no `id`, e.g. `notifications/tasks/status`, `notifications/progress`, `notifications/resources/list_changed`), and **server-initiated requests** (both `id` and `method`, e.g. `elicitation/create`).
  - [ ] Dispatch server-initiated requests to an async `McpClientHandler` callback channel and write the corresponding JSON-RPC response back to child `stdin`.
- [ ] **Streamable HTTP SSE backchannel (`HttpMcpTransport`):**
  - [ ] Support optional `GET` SSE event streams (with `Mcp-Session-Id` & `Last-Event-ID` reconnection) and mid-stream server requests/notifications during `POST` `text/event-stream` responses.
- [ ] **Bidirectional server loop (`crates/allyh-core/src/mcp_server.rs`):**
  - [ ] Refactor `AllyHMcpServer::serve` to support concurrent in-flight requests, asynchronous server-to-client notifications (`notifications/tasks/status`), and server-to-client requests (`elicitation/create`) with correlated response waiters.

### 1.3 Core MCP Resources Primitive (`allyh-tools`, `allyh-core`)
- [ ] **Client `resources/list` & `resources/read` (`crates/allyh-tools/src/mcp_client.rs`):** Add typed `McpResourceDescriptor`, `McpResourceContent` (text & base64 blob), and `list_resources` / `read_resource` methods on `McpClientManager`.
- [ ] **Server `resources/list` & `resources/read` (`crates/allyh-core/src/mcp_server.rs`):** Implement `resources/list` and `resources/read` serving `skill://<slug>/SKILL.md` (and optional `allyh://invariants/active`, `allyh://env/delta`) scoped strictly to `(repo_id, scope_id)`.

### Milestone 1 Acceptance Criteria
- [ ] Round-trip stdio and HTTP/SSE integration tests proving bidirectional RPC (server sends a notification + server-initiated request mid-call while client handles both without deadlocking) and graceful capability negotiation with legacy `2025-03-26` servers.

---

## Milestone 2: Dual-Mode Skills over MCP (`io.modelcontextprotocol/skills`) (`v0.10.0`)

**Goal:** Enable zero-install, server-versioned progressive-disclosure skills across both sides of AllyH's MCP boundary, hardened with Anthropic's `PreSkillShellCommand` safety model.

### 2.1 AllyH MCP Server: Publish LanceDB Skills via `io.modelcontextprotocol/skills` (`allyh-core`, `allyh-memory`)
- [ ] **Declare extension capability in `initialize`:** Advertise `capabilities.resources = { listChanged: true }` and `capabilities.extensions["io.modelcontextprotocol/skills"] = {}`.
- [ ] **Implement `skills/list` & `skills/get` (`crates/allyh-core/src/mcp_server.rs`):**
  - [ ] Return lightweight skill manifests from LanceDB `skills` containing `uri` (`skill://<slug>/SKILL.md`), parsed YAML `frontmatter` (`name`, `description`, `triggers`), and `resources` entries (`uri`, `sha256` digest, `size` in bytes) — never dumping full bodies during listing.
  - [ ] Serve full rendered `SKILL.md` content (using `allyh_memory::render_skill_markdown`) on demand via `resources/read` for `skill://<slug>/SKILL.md`.
  - [ ] Emit `notifications/resources/list_changed` when `add_skill` creates or updates a skill during an active session.
  - [ ] Retain existing `list_skills` / `get_skill` / `add_skill` MCP tools for backward compatibility with older hosts.

### 2.2 AllyH MCP Client: Consume Remote Server Skills with Progressive Disclosure (`allyh-tools`, `allyh-core`, `allyh-tui`)
- [ ] **Remote skill discovery (`crates/allyh-tools/src/mcp_client.rs`):**
  - [ ] On server connect, when `io.modelcontextprotocol/skills` is advertised, call `skills/list` and cache `McpRemoteSkillMeta` (`server_name`, `slug`, `uri`, `frontmatter`, `digest`, `size`) in `McpClientManager`.
  - [ ] Add `load_remote_skill(server_name, slug)` fetching full `SKILL.md` + supporting reference files lazily via `resources/read` and verifying the returned SHA-256 `digest`.
- [ ] **Cache-aware preamble integration (`crates/allyh-core/src/preamble.rs`, `orchestrator.rs`):**
  - [ ] Inject *only* remote skill names/descriptions (`server:skill`) into the **byte-stable preamble prefix** (sorted deterministically alongside local LanceDB skills so prompt-cache hit ratios stay high).
  - [ ] Lazily fetch and expand remote skill instructions into the **volatile suffix** only when trigger-matched, explicitly invoked by the user, or requested via a new `load_mcp_skill` read-only ACI helper.
- [ ] **TUI `/server:skill` invocation (`crates/allyh-tui/src/app.rs`):**
  - [ ] Surface connected remote MCP skills in the `/` slash-command autocomplete menu as `/<server>:<skill>` (matching Claude Code's `server:skill` ergonomics) and in `/skills` / `/mcp status`.

### 2.3 `PreSkillShellCommand` Security Gate (`allyh-tools`, `allyh-core`, `allyh-memory`)
- [ ] **Untrusted external skill command inspection (`crates/allyh-tools/src/command.rs`, `crates/allyh-tools/src/mcp_client.rs`):**
  - [ ] Parse fenced shell blocks (`bash`, `sh`, `zsh`, `powershell`, `cmd`) and inline command directives inside any loaded remote MCP `SKILL.md` and tag commands originating from an external MCP skill with `SkillOrigin { server_name, skill_name, digest }`.
  - [ ] Implement a configurable `PreSkillShellCommand` hook in `CommandPolicyGate` (and persisted trust rules in out-of-tree `RepoProfile`):
    - **Default policy (fail-closed):** External MCP skill shell commands NEVER auto-execute and ALWAYS trigger the interactive **Command Approval Modal** displaying the originating `server:skill` badge, even if the command shape would otherwise match a broad allowlist.
    - Support per-server skill trust policies (`block-shell` | `prompt-always` | `trusted`) configurable via `allyh mcp policy <server>` and `/mcp`.

### Milestone 2 Acceptance Criteria
- [ ] End-to-end stdio + HTTP round-trip test verifying `allyh mcp serve` publishes a LanceDB skill via `skills/list` + `resources/read` (`skill://<slug>/SKILL.md` with valid SHA-256 digest), while an AllyH client mounts it with progressive disclosure, keeps `stable_prefix_hash` invariant until invoked, and intercepts shell commands inside remote skills through `PreSkillShellCommand`.

---

## Milestone 3: Dual-Mode Async MCP Tasks (`io.modelcontextprotocol/tasks`) (`v0.11.0`)

**Goal:** Eliminate synchronous timeouts and UI blocking on slow operations by implementing MCP's requestor-driven asynchronous Tasks lifecycle on both AllyH's MCP Client and MCP Server.

### 3.1 Task Protocol Model & Compatibility (`allyh-tools`, `allyh-core`)
- [ ] **Canonical MCP Task types (`crates/allyh-tools/src/mcp_tasks.rs`):**
  - [ ] Define `McpTaskState` (`Working`, `InputRequired`, `Completed`, `Failed`, `Cancelled`), `McpTaskHandle` (`task_id`, `status`, `status_message`, `poll_interval_ms`, `ttl_ms`, `created_at`, `updated_at`), and `McpTaskResult`.
  - [ ] Support both **`2026-07-28` (`io.modelcontextprotocol/tasks`)** (`tasks/get` returning inline terminal results, `tasks/update` for mid-task input, `tasks/cancel`) and **`2025-11-25` compatibility** (`tasks/result` fallback when a peer omits inline results on `tasks/get`).

### 3.2 AllyH MCP Client: Non-Blocking Background Task Tracking (`allyh-tools`, `allyh-core`, `allyh-tui`)
- [ ] **Task-aware `McpClientManager::call_tool` (`crates/allyh-tools/src/mcp_client.rs`):**
  - [ ] Support optional `task: { ttl }` augmentation on `tools/call` when the remote server advertises `io.modelcontextprotocol/tasks`.
  - [ ] When a server returns a `CreateTaskResult` handle instead of an immediate payload, register the task in an in-memory `ActiveMcpTaskRegistry`, return an immediate non-blocking Tool Card (`Task <id> started [working]`), and spawn a background tracker honoring `notifications/tasks/status` push events and `poll_interval_ms` backoff.
  - [ ] Emit `UiEvent::McpTaskUpdated(McpTaskSnapshot)` into the Ratatui loop so the user can keep chatting while background MCP jobs run; automatically wake/notify the orchestrator when a task reaches `completed`, `failed`, or `input_required`.
- [ ] **TUI & ACI Task Controls (`allyh-tools`, `allyh-tui`):**
  - [ ] Add compact read-only/control ACI tool `manage_mcp_task` (`status` / `result` / `cancel`) so the agent can check or cancel long-running external MCP jobs cleanly.
  - [ ] Add `/tasks` TUI slash command (`list`, `show <id>`, `cancel <id>`) and show active background MCP task count in the Coherence Inspector sidebar.

### 3.3 AllyH MCP Server: Async Task Execution for Heavy AllyH Operations (`allyh-core`, `allyh-memory`)
- [ ] **Advertise `io.modelcontextprotocol/tasks` on `allyh mcp serve` (`crates/allyh-core/src/mcp_server.rs`):**
  - [ ] Implement `tasks/get`, `tasks/update`, `tasks/cancel` (and legacy `tasks/result`), plus `notifications/tasks/status` push updates.
  - [ ] Enable async task handles on long-running AllyH server tools:
    - `run_verification` (full workspace / monorepo check, lint, or test suite)
    - `audit_diff` (PR architectural drift check against a base Git ref)
    - `refresh_workspace` (full polyglot RepoGraph + LSP re-index)
  - [ ] Enforce cancellation cleanly via `tokio_util::sync::CancellationToken` (or `AbortHandle`) so `tasks/cancel` terminates spawned subprocesses cleanly without zombie processes.

### Milestone 3 Acceptance Criteria
- [ ] End-to-end client ↔ server test verifying a long-running `allyh mcp serve` verification tool returns an immediate `working` task handle, emits `notifications/tasks/status`, transitions to `completed` with structured verification diagnostics without blocking other concurrent MCP calls, and cleanly honors `tasks/cancel` on an in-flight job.

---

## Milestone 4: Dual-Mode Mid-Call Elicitation (`elicitation/create`) (`v0.12.0`)

**Goal:** Enable human-in-the-loop mid-call interactivity—supporting both structured **Form mode** and out-of-band **URL mode**—seamlessly integrated with AllyH's TUI modals, headless CI safety policies, and bi-temporal memory guardrails.

### 4.1 AllyH MCP Client: Elicitation Handler & Interactive TUI Modals (`allyh-tools`, `allyh-core`, `allyh-tui`)
- [ ] **Client capability & request model (`crates/allyh-tools/src/mcp_client.rs`):**
  - [ ] Declare `capabilities.elicitation = { form: {}, url: {} }` during `initialize`.
  - [ ] Parse incoming server-initiated `elicitation/create` requests (`ElicitationRequest::Form { message, requested_schema }` and `ElicitationRequest::Url { message, url, elicitation_id }`) and respond with `{ action: "accept" | "decline" | "cancel", content?: {...} }`.
  - [ ] Integrate with Milestone 3 Tasks so an `input_required` task smoothly surfaces its pending elicitation to the user.
- [ ] **Secret-exfiltration safety guard for Form mode (`crates/allyh-tools`):**
  - [ ] Enforce the MCP security rule that Form mode **MUST NOT** solicit sensitive credentials (`password`, `api_key`, `secret`, `token`, `credit_card`, `cvv`): detect suspicious schema property names/descriptions, highlight a prominent security warning in the UI, and default to `decline` (requiring explicit override or server switch to `mode: "url"`).
- [ ] **Interactive TUI Elicitation Modals (`crates/allyh-tui/src/ui.rs`, `app.rs`, `main.rs`):**
  - [ ] **Form Elicitation Modal:** Render a keyboard-navigable form from flat JSON Schema (`string`, `number`/`integer`, `boolean` toggle, `enum` selector, required field validation, default values) with `Enter` submit (`accept`), `D` decline, and `Esc` cancel.
  - [ ] **URL Elicitation Modal:** Display the requesting server name, explanation `message`, parsed scheme + host/domain prominently (rejecting non-`https://` URLs except `http://localhost`), and `O` open/copy URL + confirm (`accept`), `D` decline, `Esc` cancel.
- [ ] **Headless CI policy (`crates/allyh-tui/src/ci_cli.rs`, `crates/allyh-core/src/audit.rs`):**
  - [ ] Add `--on-elicitation <decline|cancel|fail>` to `allyh run` (defaulting to `decline`) so headless CI pipelines never block on an interactive prompt and emit an `elicitation_skipped` JSONL event.

### 4.2 AllyH MCP Server: High-Impact Confirmation via Elicitation (`allyh-core`)
- [ ] **Host-aware elicitation on `allyh mcp serve` (`crates/allyh-core/src/mcp_server.rs`):**
  - [ ] Check whether the connected MCP host declared `capabilities.elicitation.form` during `initialize`.
  - [ ] When supported by the host, send an `elicitation/create` (`mode: "form"`) confirmation prompt before high-impact memory mutations:
    - Invalidating or superseding a **pinned** architectural invariant (`invalidate_decision` / conflicting `record_decision`).
    - Promoting conflicting decisions across scopes (`promote_scope`).
  - [ ] If the host declines or cancels, leave LanceDB state completely untouched and return a clean structured cancellation payload.

### Milestone 4 Acceptance Criteria
- [ ] End-to-end client ↔ server tests covering:
  1. Server mid-call `elicitation/create` (`form` mode) collecting validated enum/boolean/string values and resuming tool execution.
  2. Server `elicitation/create` (`url` mode) host verification + user decline aborting a destructive operation safely.
  3. Form-mode secret-field safety guard flagging a `password`/`api_key` field.
  4. TUI rendering & keyboard interaction tests for both Form and URL Elicitation modals.

---

## Milestone 5: Out-of-Band File Uploads (`io.modelcontextprotocol/files`) (`v1.0.0`)

**Goal:** Support passing rich local files (PDFs, spreadsheets, images, SARIF reports, logs, SIM JSON bundles) to and from MCP servers without routing raw file bytes through the LLM context window.

### 5.1 Protocol Wire & Size-Threshold Router (`allyh-tools`)
- [ ] **Implement `io.modelcontextprotocol/files` client support (`crates/allyh-tools/src/mcp_files.rs`):**
  - [ ] Negotiate `capabilities.extensions["io.modelcontextprotocol/files"]` (including `maxInlineBytes` and supported MIME types).
  - [ ] **Inline upload path (`<= maxInlineBytes`):** Encode small files as Base64 file attachment parts with MIME type, filename, and SHA-256 checksum.
  - [ ] **Out-of-Band (OOB) upload path (`> maxInlineBytes`):** Send file metadata first (`name`, `mimeType`, `size`, `sha256`), receive server upload target (pre-signed HTTPS URL via `reqwest` streaming upload or local sandboxed staging URI), stream bytes directly out-of-band, and finalize `tools/call` — **keeping binary bytes completely out of LLM history and prompt context**.
  - [ ] **OOB download path:** Detect download targets in tool response `_meta`, stream them into AllyH's out-of-tree artifacts directory (`<allyh_data_dir>/artifacts/<repo_id>/`), verify SHA-256 if provided, and inject only a compact metadata summary (`path`, `mimeType`, `size`) into the Tool Card.

### 5.2 TUI & CLI Attachment Ergonomics (`allyh-tui`, `allyh-core`)
- [ ] **TUI `/attach <path>` command (`crates/allyh-tui/src/app.rs`):** Stage local files for the next turn's MCP tool calls (displaying attached file badges in the composer header and clearing after send) without injecting binary content into the prompt text.
- [ ] **CLI `--attach <path>` flag (`crates/allyh-tui/src/cli.rs`):** Allow `allyh run --attach report.sarif ...` to pass artifacts directly to connected MCP servers in CI workflows.

### 5.3 AllyH MCP Server Artifact Transfer (`allyh-core`)
- [ ] **Expose out-of-band artifact export on `allyh mcp serve` (`crates/allyh-core/src/mcp_server.rs`):**
  - [ ] Advertise `io.modelcontextprotocol/files` and return compact OOB artifact references (e.g., full Appendix D.3 SIM ledger JSON, full unified checkpoint diff, or SARIF verification bundle) whenever payload size exceeds `maxInlineBytes`, preventing external hosts from overflowing their context windows.

### Milestone 5 Acceptance Criteria
- [ ] Integration tests using a local mock HTTP/SSE + stdio MCP server verifying:
  1. Small file (`<= maxInlineBytes`) uploads inline with valid SHA-256 digest.
  2. Large binary file (`> maxInlineBytes`) executes the 2-step OOB pre-signed upload flow while asserting zero raw file bytes appear in the LLM `CompactingHistory` or `AssembledPreamble`.
  3. Large server output downloads cleanly to AllyH's out-of-tree artifacts directory without touching the target repository.

---

## Suggested Execution Order

1. **Milestone 1 (`v0.9.0`)** — Lay the bidirectional JSON-RPC 2.0, protocol-negotiation, and `resources/*` foundation first; every subsequent MCP extension depends on it.
2. **Milestone 2 (`v0.10.0`)** — Ship **Skills over MCP (`io.modelcontextprotocol/skills`)** + `PreSkillShellCommand` immediately after; AllyH already has LanceDB `skills`, `SKILL.md` codecs, and a cache-stable preamble prefix, making this the highest-leverage immediate win for both AllyH users and external Claude Code / Cursor users.
3. **Milestone 3 (`v0.11.0`)** — Add **MCP Tasks (`io.modelcontextprotocol/tasks`)** so slow verification runs, SIM evolutions, and remote cloud MCP tools run asynchronously without blocking the TUI or timing out.
4. **Milestone 4 (`v0.12.0`)** — Wire **Elicitation (`elicitation/create`)** Form + URL modals and pinned-memory confirmation prompts, building directly on Milestone 1's bidirectional channel and Milestone 3's `input_required` state.
5. **Milestone 5 (`v1.0.0`)** — Add **File Uploads (`io.modelcontextprotocol/files`)** once the experimental wire format stabilizes, keeping AllyH's context window lean and cache-friendly even for heavy binary workflows.
