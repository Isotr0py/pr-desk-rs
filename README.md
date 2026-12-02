# PR Desk (pr-desk-rs)

A native GitHub PR review workbench built with Rust and egui/eframe. It combines
a dense, keyboard-driven PR dashboard with dynamic multi-agent pre-review and a
real, embedded Kimi CLI.

![PR list and review details](docs/screenshot-review.png)
![Embedded Kimi CLI session](docs/screenshot-kimi.png)

> [!NOTE]
> This is a personal app built around my own review workflow. The source is
> shared for reference; some defaults and tooling reflect that workflow.

## What it does

- Shows PRs in dense, sortable groups with review scores, CI, author, turn,
  diff size and age. Includes search, batch actions and keyboard navigation.
- Provides conversation, checks and a compact Files/Diff view with real line
  numbers and per-file collapse.
- Runs dynamic multi-agent pre-reviews from natural-language requirements. A
  coordinator selects task-appropriate experts and real diff hunks within bounded
  call and round budgets, with live activity, explicit coverage, readable reports
  and persistent follow-up feedback.
- Embeds the full Kimi CLI, including plugins, MCP tools, slash commands and
  resumable sessions. Multiple PR sessions can stay open at once.
- Gives each PR a lightweight bare context with base/head history, the PR body
  and diff, backed by one shared bare mirror per remote repository. Updates fetch
  only the current PR ref without a persistent worktree, duplicate pack files or
  `git pull`, and new commits do not force a session reset.
- Includes GitHub notifications, local/remote data-source profiles, database
  export, and database import as a copy in a new profile.
- Supports Chinese and English, light/dark and Glass themes, font scaling and
  tray integration.

## Building

The desktop app needs a Rust toolchain with 2024 edition support and `git` on
PATH. Building the Web UI also needs Node.js 22+ and npm; Node is not needed at
runtime.

```sh
cargo run --release

# Build the browser client and a lower-memory desktop/server release
# (CARGO_INCREMENTAL=0, -j2; requires Bash)
bash scripts/build-release.sh --locked
```

Windows is the primary desktop development target. CI tests Windows x86_64,
Linux x86_64 and macOS ARM64 on pull requests, main and tags. Main/tag pushes
and manual workflow runs also package all three platforms; a `v*` tag publishes
the three packages in one GitHub Release.

Optional runtime tools:

- An installed, signed-in `kimi` CLI for embedded sessions.
- An OpenAI-compatible endpoint for dynamic multi-agent pre-review. Kimi CLI uses
  its own account and configuration.

The desktop UI uses eframe's glow renderer; wgpu/naga is intentionally not
compiled. The independent React client lives in `webui/`; the Rust server only
provides its JSON/WebSocket API and serves the production bundle.

## Web UI over Tailscale

Build the browser client first. Release archives already contain the equivalent
`webui/` directory beside the executable.

```sh
npm --prefix webui ci
npm --prefix webui run build
```

The easiest way to start the Web UI is in the native desktop: open **Settings >
Web UI**, keep the default loopback address or enter your Tailscale IP, and click
**Start**. It is stopped by default and never auto-starts. A blank access token is
replaced with a securely generated 32-byte random token; use **Copy** and save it
in your password manager. Bind, port, token and the Web Kimi choice are saved in
`config.toml` when Start is clicked. The running URL is shown in the tab; Stop
shuts it down before connection settings can be changed. This embedded server
uses the desktop's existing data and background worker, not a second process.

For a headless office Mac mini, install and sign in to Tailscale, then generate a
random access token and save it in your password manager. The CLI remains
available as an alternative to the desktop controls:

```sh
openssl rand -hex 32
export PR_DESK_WEB_TOKEN='<the-generated-token>'
export TAILSCALE_IP="$(tailscale ip -4 | head -n 1)"
cargo run --release -- serve \
  --config /absolute/path/to/config.toml \
  --bind "$TAILSCALE_IP" --port 8787
```

At home, join the same tailnet and open `http://<mac-mini-tailscale-ip>:8787`.
The server accepts only loopback or Tailscale bind addresses; it deliberately
rejects wildcard and public addresses. API requests require the token. The
login cookie is HTTP-only and same-site, and Tailscale encrypts the connection.

Add `--enable-web-kimi` to enable the browser terminal. This runs the signed-in
Kimi CLI on the Mac mini with the same permissions as the native terminal,
including `--yolo`; it is **remote command execution**, not a restricted chat.
Keep it disabled unless needed and never expose it outside your tailnet.

For `launchd`, use the same absolute `--config` and `serve` arguments, set the
working directory to the checkout or unpacked release, and provide
`PR_DESK_WEB_TOKEN_FILE` as an absolute path to a `chmod 600` token file instead
of putting the token in the plist. Run only one desktop or server process per
data directory. Remote secret settings, database file management and arbitrary
shell access are not part of the Web API.

For frontend development, run the Rust server and then
`npm --prefix webui run dev`; Vite proxies `/api`, including WebSockets.

## Configuration

A commented `config.toml` is created on first launch. Prefer editing it from the
in-app settings page, which covers GitHub access, LLM settings, concurrency,
automatic pre-review, themes, data-source profiles and Kimi paths.

Configuration is read from `config.toml` beside the executable, or from the
working directory when the executable has none. Runtime data lives in `data/`
beside the active configuration file.

`GITHUB_TOKEN` and `LLM_API_KEY` override their corresponding config values.
Other tokens are stored in plaintext, so do not commit or share the file.

`kimi_workspace_root` defaults to `data/kimi-workspaces` and can be absolute or
relative to the data directory. Each PR has a lightweight context containing
only metadata and a `.git` pointer to one shared bare mirror per remote
repository under `.git-mirrors/`. Kimi reads the complete source and history with
`git show`, `git grep` and `git diff`; there is no persistent source checkout or
duplicate pack file. Keep mirrors with the workspace when moving or backing it
up, and only delete legacy `worktree/` directories after confirming they contain
no uncommitted changes.

## Dynamic multi-agent pre-review

**Run review**, or send natural-language requirements in the review discussion,
to freeze a base/head/diff snapshot. A coordinator examines those real hunks and
chooses the number and roles of experts for the task: a small change can use one
generalist, while security, database, concurrency or other specialists are added
only when the change calls for them. Generalists fill unassigned hunks, and an
optional second round can recheck failures, coverage gaps and cross-domain
interactions. There is no fixed expert panel.

The default budget is 8 model calls per review run across the coordinator and
experts, with at most 2 rounds, 4 experts per round and 12 hunks per expert.
Reports show calls used against that budget, role activity, warnings, per-file
and total hunk coverage, and excluded files. Failed experts, invalid references,
incomplete coverage, or follow-up work left unfinished by budget limits make the
result explicitly partial; such a result cannot be marked ready. Each follow-up
discussion has a separate bounded budget and also consumes model-provider quota.

`review_concurrency` (1-16) limits concurrent PR review runs, not the number of
agents within one run. `auto_review_on_insert` defaults to `false`; enable it
only when automatic model usage is acceptable. Quiet watch polls never invoke a
model.

Every finding must cite a hunk assigned to its expert and a valid old- or new-side
line range. The app verifies citations against the frozen diff and backfills the
path and source excerpt; unverifiable findings are discarded and the report is
marked partial. The readable report includes a core-change guide, deduplicated
findings with severity and suggested fixes, validation, coverage and orchestration
details, and can be copied as Markdown.

Runs, role activity, reports and discussion messages are persisted in the active
profile's SQLite database. Feedback can be anchored to a finding or hunk; the
coordinator routes it to relevant existing experts and adds a new domain expert
only when needed, using the same frozen snapshot without refetching GitHub.
Feedback is persisted before queueing, and interrupted messages become retryable
drafts when the worker restarts. Previous reports and older heads are read-only;
review the current head to continue.

Desktop and Web share the same backend review projection and equivalent UX for
requirements, live agent activity, readable reports, finding/hunk-anchored
feedback, and loading, pending, partial, error and stale states. Responsive
layout can differ without removing functionality.

Validation describes static inspection only. The review engine does not execute
shell commands, builds or tests: executable tests are **Not run**, model-provided
validation notes are labelled as non-engine execution, and unexecuted tests are
never marked as passed. A ready verdict is not a claim that tests or visual
verification ran.

The retired Kimi deep-review track no longer starts or resumes runs. Migration
preserves existing legacy deep/agent-review tables and their history; active work
and open decisions are marked superseded rather than deleted, and fresh databases
do not create those legacy tables. Legacy pre-review reports remain available as
read-only fallback, with legacy scores labelled separately.

## Testing

Run `npm --prefix webui ci` in a fresh checkout or after frontend lockfile
changes. For daily iteration:

```sh
cargo test --lib --locked
npm --prefix webui test
```

Before finalizing a change, run the complete Rust target set and frontend
production build (which includes TypeScript checking):

```sh
cargo test --all-targets --locked
npm --prefix webui test
npm --prefix webui run build
```

The suite covers frozen snapshots, dynamic expert selection and budgets,
real-hunk citation validation, coverage and partial verdicts, Markdown reports,
persistent runs and feedback, legacy-history freezing, shared Desktop/Web
fixtures, review and sync logic, configuration, database migration and backup,
deep Git history, shared mirror reuse, offline bare-context rebuilding,
concurrent context creation, real terminal I/O, the authenticated Web API and
React client behavior. Model orchestration tests use mocks; they do not certify a
real provider or Desktop/Web visual behavior.

## Third-party

- [egui / eframe](https://github.com/emilk/egui)
- [open-code-review](https://github.com/alibaba/open-code-review), used by the
  retained legacy OCR integration
- [egui_xterm](https://crates.io/crates/egui_xterm), with a small vendored patch
  for Glass terminal backgrounds
- [React](https://react.dev/), [Vite](https://vite.dev/) and
  [xterm.js](https://xtermjs.org/) for the independent browser client
- [rusqlite](https://github.com/rusqlite/rusqlite)

## License

[GPLv3](LICENSE).
