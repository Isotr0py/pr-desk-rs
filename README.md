# PR Desk (pr-desk-rs)

A native GitHub PR review workbench built with Rust and egui/eframe. It combines
a dense, keyboard-driven PR dashboard with LLM/OCR pre-review and interactive
Kimi ACP sessions.

![PR list and review details](docs/screenshot-review.png)
![Embedded Kimi session](docs/screenshot-kimi.png)

> [!NOTE]
> This is a personal app built around my own review workflow. The source is
> shared for reference; some defaults and tooling reflect that workflow.

## What it does

- Shows PRs in dense, sortable groups with review scores, CI, author, turn,
  diff size and age. Includes search, batch actions and keyboard navigation.
- Provides conversation, checks and a compact Files/Diff view with real line
  numbers and per-file collapse.
- Runs conventional LLM pre-reviews with summaries, dimensions and OCR
  line-level comments, live progress and optional auto-review.
- Runs persistent Kimi deep reviews with structured findings, resumable sessions,
  incremental re-reviews and a Needs-you inbox for reports, stale heads, CI and
  agent decisions.
- Runs one shared `kimi acp` subprocess with independent, resumable sessions per
  PR. Structured messages, tool calls, plans and permission requests stay alive
  across PR switches and Web disconnects; different sessions can run concurrently.
- Gives each PR a lightweight bare context with base/head history, the PR body
  and diff, backed by one shared bare mirror per remote repository. Updates fetch
  only the current PR ref without a persistent worktree, duplicate pack files or
  `git pull`. Interactive sessions retain their original snapshot directory when
  resumed; start a new session to bind the latest PR head.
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

Prebuilt archives are available from the repository's Releases page. Download
the `nightly` prerelease for Windows x86_64, Linux x86_64 or macOS ARM64, extract
it and run the app; no Rust or Node.js toolchain is required. The fixed `nightly`
tag is updated after a successful build of each new commit on `main`. Stable `v*`
releases provide the same three platform packages.

Nightly and stable builds check for updates automatically at startup, and you can
also check manually under **Settings > General**. After you confirm the download
and restart, the updater updates the main program, Web UI and OCR while preserving
`config.toml`, `data/` and `review_prompt.md`. Older versions without the updater
must first be upgraded manually by downloading a Release that includes it.

Windows is the primary desktop development target. CI tests Windows x86_64,
Linux x86_64 and macOS ARM64 on pull requests, main and tags. Main/tag pushes
and manual workflow runs also package all three platforms.

Optional runtime tools:

- An installed, signed-in `kimi` CLI for embedded sessions.
- `bin/ocr.exe` (Windows) or `bin/ocr` (Unix) for OCR line-level comments. Run
  `python scripts/fetch_ocr.py` to download it, or set `ocr_path`. Scored LLM
  reviews work without OCR.
- An OpenAI-compatible endpoint for conventional pre-review. Kimi CLI uses its
  own account and configuration.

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

Add `--enable-web-kimi` to enable browser ACP sessions. This runs the signed-in
Kimi CLI on the Mac mini. Approving a tool permission can grant the same file or
shell access as the native UI, so this is **remote command execution capability**,
not a restricted chat. Keep it disabled unless needed and never expose it outside
your tailnet.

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
in-app settings page, which covers GitHub access, LLM/OCR settings, concurrency,
automatic pre-review, themes, data-source profiles and Kimi paths.

Configuration is read from `config.toml` beside the executable, or from the
working directory when the executable has none. Runtime data lives in `data/`
beside the active configuration file.

`GITHUB_TOKEN` and `LLM_API_KEY` override their corresponding config values.
Other tokens are stored in plaintext, so do not commit or share the file.

`glass_wallpaper_path` selects an optional PNG/JPEG background for Glass themes,
and `glass_wallpaper_opacity` controls its opacity from 0 to 1. Paths can be
absolute or relative to the data directory. The wallpaper keeps its aspect ratio
and is center-cropped to cover the window. Regular light/dark themes are unchanged.

`kimi_workspace_root` defaults to `data/kimi-workspaces` and can be absolute or
relative to the data directory. Each PR has a lightweight context containing
only metadata and a `.git` pointer to one shared bare mirror per remote
repository under `.git-mirrors/`. Kimi reads the complete source and history with
`git show`, `git grep` and `git diff`; there is no persistent source checkout or
duplicate pack file. Conventional OCR uses a temporary checkout that is deleted
when the task finishes or is cancelled. Keep mirrors with the workspace when
moving or backing it up, and only delete legacy `worktree/` directories after
confirming they contain no uncommitted changes.

## Agent deep reviews

**Review with Kimi** creates a durable review session and run queue in the active
profile's SQLite database. Each run captures a consistent base/head/diff snapshot.
Only a complete, validated report can advance the reviewed head. Failures,
cancellations, partial reports, CI-only checks and late superseded runs do not
move that baseline.

A new PR head marks the review stale. Re-review resumes the same Kimi session,
checks the delta from the last successful head, and reconciles every previous
finding as open, fixed or obsolete. Findings also have independent local
accept/dismiss/reopen decisions. The Needs-you view collects unread reports,
failures, stale reviews, CI failures and agent decision cards.

`agent_review_concurrency` defaults to 2 and is independent of conventional
pre-review concurrency. `auto_agent_rereview` defaults to `false`; enable it only
when automatic Kimi quota usage is acceptable. Quiet watch polls never invoke a
model.

Reviews are read-only by default. GitHub comments, review submission, merge,
push and code edits require an application-level confirmation separate from the
agent's suggestion. Free text is only accepted for clarification. Every external
action rechecks that its run head, reviewed head and remote head still match;
stale decisions cannot write to a newer PR head. The application records the
decision and result. Kimi plugins and MCP tools are not an OS-level sandbox, so
the approval boundary does not replace isolating untrusted repositories or
configuring CLI permissions.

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

Tests cover review and sync logic, agent report validation, review baselines,
finding reconciliation, persistent queues, decisions, configuration, database
migration and backup, deep Git history, shared mirror reuse, offline bare-context
rebuilding, concurrent context creation, temporary OCR checkout cleanup, ACP
protocol and session lifecycles, the authenticated Web API and React client behavior.

## Third-party

- [egui / eframe](https://github.com/emilk/egui)
- [open-code-review](https://github.com/alibaba/open-code-review), used by the
  optional OCR sidecar
- [Agent Client Protocol](https://agentclientprotocol.com/) for interactive Kimi sessions
- [React](https://react.dev/) and [Vite](https://vite.dev/) for the independent browser client
- [rusqlite](https://github.com/rusqlite/rusqlite)

## License

[GPLv3](LICENSE).
