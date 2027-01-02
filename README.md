
# sponsored placement

# 赞助位

## This project is sponsored by UFLY AI.

## 本项目由UFLY AI赞助支持 

[UFLY AI](https://uflyai.com/register?aff=S5354RMSS46W)

- 0.05x deepseek v4.1-flash-1214. value for money.
- 0.15x deepseek v4.1-flash-1214. The official transit station is upstream.
- 0.1x GLM The official transit station is upstream.
- 0.09x GPT Benefits Group.
- 0.13x GPT value for money.
- 0.19x GPT company.
- 0.29x Grok value for money.
- 0.45x Gemini company.
- 0.6x Gemini company, Ultra-High Cache.
- 0.7x Kiro Ultra-High Cache.
- 1x GPT image generated.
- 1.5x Claude Code Max

# Desktop Rust

A native **Rust + GPUI 0.3** rewrite workspace for a GitHub Desktop-compatible Git client.

The project is in the foundation stage. The current vertical slice opens a local
Git repository and displays its status, branch refs, recent history, and
per-file diffs. It supports file-level, hunk-level, and individual changed-line staging (including selecting several hunks or lines), unstaging, discarding unstaged
worktree changes, commit, amend, local branch create/switch/delete, and merging
local branches, starting rebase/cherry-pick/revert operations, and resuming
paused merge, rebase, cherry-pick, and revert operations with conflict
continue/skip/quit/abort via a Rust application service, a Git CLI adapter, and
a native GPUI desktop view, including an in-app interactive rebase todo editor.
The text fields support selection, copy/cut/paste, undo/redo, per-line Home/End
and mouse caret placement; Tab/Shift+Tab and Enter/Space operate the focusable
buttons and selectable file, branch, and history rows. When an action unmounts
the focused control, focus recovers to a persistent top-bar action.
The top bar also offers Browse… to select a repository folder with the native
system chooser. Beside the path field, the REPOSITORY button opens a dropdown
of previously opened repositories for switching between them. The app keeps a
local SQLite repository registry, lists recently
opened repositories on the welcome page with alias editing, missing-folder
handling and removal, and reopens the last repository when it starts without a
command-line path. The welcome page can back up the registry to a SQLite file
and restore a snapshot after explicit confirmation. The status bar offers
English, 简体中文, 日本語, and 한국어 language buttons; the chosen UI language is
saved in the registry and restored at startup.
Only one instance runs per user profile: launching again raises the existing
window, and a repository path on the second command line is forwarded to the
running instance and opened there.

There is **no WebView, Tauri, Electron, browser runtime, Node.js/npm toolchain,
or TypeScript UI** in the desktop delivery path. The desktop binary, the view,
and the business logic are all Rust. See
[ADR-0002](docs/adr/0002-gpui-native-desktop.md) for the GUI decision.

## Current status

The current feature checklist is maintained in
[current status checklist](docs/status-checklist.md).

See [implementation progress](docs/implementation-progress.md) for completed items
and known gaps. Current decisions and design material:

- [Architecture decision: GPUI native desktop](docs/adr/0002-gpui-native-desktop.md)
- [Architecture decision: runtime i18n](docs/adr/0003-runtime-i18n.md)
- [Architecture decision: release packaging, signing, and updates (proposed)](docs/adr/0004-release-packaging.md)
- [Architecture decision: SSH/remote sync foundation](docs/adr/0005-ssh-remote-foundation.md)
- [Architecture decision: single-instance coordination](docs/adr/0006-single-instance.md)
- [Rust migration plan](docs/rust-migration-plan.md) — historical analysis; its Tauri/WebView UI parts are superseded by ADR-0002
- [Business layer in Rust](docs/rust-business-layer.md)
- [Electron capabilities → desktop shell map](docs/electron-to-rust-shell-map.md) — Tauri-era checklist kept for planning reference
- [Implementation roadmap](docs/implementation-roadmap.md)

The library layer includes a remote Git foundation (fetch, fast-forward-only
pull, and push) with read-only SSH public-key discovery. It is not wired into
the desktop UI and has been tested only against local bare repositories; see
[ADR-0005](docs/adr/0005-ssh-remote-foundation.md).

## Prerequisites

- Rust stable 1.100.1 (see `rust-toolchain.toml`)
- Git on `PATH`
- Windows or macOS with a working desktop graphics stack for GPUI
- For building on Windows, the standard MSVC Rust toolchain and Windows SDK

Node.js, npm, a WebView runtime, Tauri CLI, and Tauri bundler are not required.

The application uses the provisional development name `Desktop Rust`. It is not
a release identity.

## Run

From the repository root:

```powershell
cargo test --workspace
cargo run -p ghd-desktop
```

Optionally pass a local repository path to open it automatically at startup:

```powershell
cargo run -p ghd-desktop -- F:\path\to\a\repository
```

Build the executable without bundling:

```powershell
cargo build -p ghd-desktop
```

### Release packaging (spike)

[ADR-0004](docs/adr/0004-release-packaging.md) and
[packaging/README.md](packaging/README.md) describe a manual packaging spike.
On Windows, `packaging\windows\package-release.ps1` builds `ghd-desktop` in
release mode, stages the executable with `LICENSE` and an end-user README, and
writes a deterministic portable zip plus a SHA-256 sidecar under
`packaging\.artifacts\windows\` (ignored by git). The output is an unsigned
preview: the executable still uses a console subsystem and has no embedded
icon/version resources; the macOS `.app` skeleton and signing/notarization
scripts are unvalidated; no installer, code signing, or automatic updater is
implemented. `.github/workflows/release.yml` is manual-only and uploads
artifacts without creating a GitHub Release; the existing `rust.yml` checks
are unchanged.

## User guide

See the [User guide](docs/user-guide.md) for detailed feature behavior,
keyboard shortcuts, conflict handling, and current limitations.

## Development

Build, verification, manual QA, architecture, and internal-contract guidance is
in [DEVELOPMENT.md](DEVELOPMENT.md). Coding-agent entry points and repository
conventions are in [AGENTS.md](AGENTS.md). Implementation status and known gaps
are tracked in [implementation progress](docs/implementation-progress.md).
