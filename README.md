# PR Desk (pr-desk-rs)

A native GitHub PR review workbench built with Rust and egui/eframe. It combines
a dense, keyboard-driven PR dashboard with LLM/OCR pre-review and a real,
embedded Kimi CLI.

![PR list and review details](docs/screenshot-review.png)
![Embedded Kimi CLI session](docs/screenshot-kimi.png)

> [!NOTE]
> PR Desk provides a focused GitHub PR review workflow. The source is shared
> for reference; its defaults and tooling support that workflow.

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

## Native egui local and remote backends

The native desktop has two backends under **Settings > Backend**:

- **Local** is the default and provides the full local workflow. It opens the
  active profile's SQLite database under `data/`, starts the background worker,
  manages local settings and database export/import, and can start local Kimi
  terminals and the embedded Web UI.
- **Remote** connects the same native UI to a PR Desk remote server through its
  authenticated HTTP/WebSocket API. The server owns the databases, profiles,
  GitHub synchronization and review jobs. The client does not open a local
  database, start a local background worker or create a local Kimi PTY in this
  mode. Language, theme and other visual preferences remain on the client.

A remote server can be either the embedded server started by a local desktop
under **Settings > Web UI**, or a standalone `serve` process on a headless host.
Both native remote clients and the React Web UI use the same access token for a
given server.

### Start a remote server

Build the Web UI bundle first, even if you only intend to use native remote
clients. Release archives already contain the equivalent `webui/` directory
beside the executable.

```sh
npm --prefix webui ci
npm --prefix webui run build
```

On the remote server or headless host:

1. Install and sign in to Tailscale, and join each client to the same tailnet.
   Prepare `config.toml` with `backend_mode = "local"`; `serve` owns a local
   database and deliberately refuses to chain to another remote backend.
2. Generate a random access token and save it in a password manager. Set exactly
   one of `PR_DESK_WEB_TOKEN` or `PR_DESK_WEB_TOKEN_FILE` before starting
   `serve`. Tokens must be 32-4096 bytes; the file form avoids putting the token
   directly in service configuration.
3. Start the server on its Tailscale address:

   ```sh
   openssl rand -hex 32
   export PR_DESK_WEB_TOKEN='<generated-token>'
   export TAILSCALE_IP="$(tailscale ip -4 | head -n 1)"
   cargo run --release -- serve \
     --config /path/to/config.toml \
     --bind "$TAILSCALE_IP" --port 8787
   ```

   `--config` selects both the configuration and its adjacent `data/` directory.
   The default bind is loopback and the default port is 8787. Only loopback and
   Tailscale bind addresses are accepted; wildcard and public addresses are
   rejected. API requests require the token, the login cookie is HTTP-only and
   same-site, and Tailscale encrypts the connection.

To enable interactive remote Kimi sessions, append `--enable-web-kimi` to the
`serve` command. For an embedded server, enable **Web Kimi** under **Settings >
Web UI** instead. This flag is required for the Kimi terminal in both browser and
native remote clients. It runs the signed-in Kimi CLI on the server with the same
permissions as a local terminal, including `--yolo`; it is **remote command
execution**, not a restricted chat. Keep it disabled unless needed and never
expose it outside your tailnet.

### Connect, reconnect and disconnect

On the native client, open **Settings > Backend**, enter the server's HTTP(S)
root URL, such as `http://pr-desk.example.invalid:8787`, and paste the same
access token. Do not append `/api`, a query or a fragment. Click **Connect** (or
**Retry connection** after editing an existing remote configuration).

Remote settings can save multiple named server entries. Select an entry from the
saved-server dropdown to fill the form with its URL and token. Saving an entry
only stores the current form as a draft; it does not connect, reconnect or
validate the server. Use **Connect** or **Retry connection** to establish a
session. Saved server details are automatically filled back into the form after
restarting the native client. While a server is active, saving another entry
leaves its current name, URL and token untouched, and edits to the active entry's
URL or token require **Retry connection** instead of **Save**.

To delete the entry for the currently active server, first choose **Disconnect
and use local backend**, then delete the entry. Remote access tokens are stored
in plaintext in the client's `config.toml`; protect that file accordingly.

A connection becomes active only after authentication, the event stream and the
initial snapshot succeed and the configuration is saved. A failed candidate
connection leaves the current local or remote session running. A successful
switch shuts down the previous backend and any embedded Web UI on the client,
then loads the server's active profile and data.

If an established event stream drops, the status changes to reconnecting. The
client retries with backoff and obtains a fresh snapshot after reconnection;
it does not silently fall back to a local database. **Disconnect and use local
backend** prepares the previously active local profile (or `local` if that
profile no longer exists) and saves the local configuration before closing the
remote session. If local database opening or configuration saving fails, the
remote session remains active. After a successful disconnect, the local worker
starts and GitHub refresh and synchronization are requested.

### Remote feature scope and server administration

The native remote UI supports PR lists, details and diffs, GitHub refresh/sync,
notifications, server-side profile operations, conventional LLM/OCR reviews, and
Kimi agent deep reviews, findings and decisions. Review work runs on the server
with the server's accounts and configuration. Interactive Kimi sessions also run
there, but require the Web Kimi enable flag described above.

GitHub credentials, repositories, polling, LLM/OCR settings, review concurrency,
Kimi CLI paths/workspaces, review prompts and data-source profiles are server
settings. Configure them in the server's local desktop settings or its
`config.toml`; the remote client does not edit those secrets or reload the local
worker configuration. Local model discovery and review-prompt editing are also
unavailable in remote mode.

SQLite export/import and database file management remain local operations.
Disconnect a native client to manage its own local files. To manage the server's
files, stop `serve` and open the same configuration with the local backend on
that host. Run only one desktop or server process per data directory. Remote
clients cannot export, import or replace server SQLite files through the API.

## Web UI over Tailscale

Build the browser client first. Release archives already contain the equivalent
`webui/` directory beside the executable.

```sh
npm --prefix webui ci
npm --prefix webui run build
```

The easiest way to start the Web UI is in the native desktop using the local
backend: open **Settings > Web UI**, keep the default loopback address or enter
the server's Tailscale IP, and click **Start**. It is stopped by default and
never auto-starts. A blank access token is replaced with a securely generated
32-byte random token; use **Copy** and save it in your password manager. Bind,
port, token and the Web Kimi choice are saved in `config.toml` when Start is
clicked. The running URL is shown in the tab; Stop shuts it down before
connection settings can be changed. This embedded server uses the desktop's
existing data and background worker, not a second process.

For a headless remote server, install and sign in to Tailscale, then generate a
random access token and save it in your password manager. The CLI remains
available as an alternative to the desktop controls:

```sh
openssl rand -hex 32
export PR_DESK_WEB_TOKEN='<generated-token>'
export TAILSCALE_IP="$(tailscale ip -4 | head -n 1)"
cargo run --release -- serve \
  --config /path/to/config.toml \
  --bind "$TAILSCALE_IP" --port 8787
```

From another machine on the same tailnet, open
`http://<remote-server-tailscale-ip>:8787`. The server accepts only loopback or
Tailscale bind addresses; it deliberately rejects wildcard and public addresses.
API requests require the token. The login cookie is HTTP-only and same-site, and
Tailscale encrypts the connection.

Add `--enable-web-kimi` to enable the browser terminal. This runs the signed-in
Kimi CLI on the remote server with the same permissions as the native terminal,
including `--yolo`; it is **remote command execution**, not a restricted chat.
Keep it disabled unless needed and never expose it outside your tailnet.

For `launchd`, use the same absolute `--config` and `serve` arguments, set the
working directory to the checkout or unpacked release, and provide
`PR_DESK_WEB_TOKEN_FILE` as an absolute path to a `chmod 600` token file instead
of putting the token in the plist. Run only one desktop or server process per
data directory. Remote secret settings and database file management are not part
of the Web API; apart from the explicitly enabled Kimi terminal, neither is
arbitrary shell access.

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

## AstrBot database plugin

The optional [AstrBot plugin](plugin/README.md) gives a trusted AstrBot Agent
direct SQL access to a PR Desk SQLite database and provides authenticated
synchronization endpoints. It does not implement GitHub fetching, LLM reviews,
or a Web admin UI. Full reads, writes and DDL are enabled by default without
per-statement confirmation: back up the database, grant access only to trusted
agents and sessions, and enable read-only mode when writes are unnecessary. See
the Chinese plugin guide for installation, configuration, tools and sync setup.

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
rebuilding, concurrent context creation, temporary OCR checkout cleanup, real
terminal I/O, the authenticated Web API and React client behavior.

## Third-party

- [egui / eframe](https://github.com/emilk/egui)
- [open-code-review](https://github.com/alibaba/open-code-review), used by the
  optional OCR sidecar
- [egui_xterm](https://crates.io/crates/egui_xterm), with a small vendored patch
  for Glass terminal backgrounds
- [React](https://react.dev/), [Vite](https://vite.dev/) and
  [xterm.js](https://xtermjs.org/) for the independent browser client
- [rusqlite](https://github.com/rusqlite/rusqlite)

## License

[GPLv3](LICENSE).
