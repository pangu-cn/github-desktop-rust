# Current status checklist

This checklist tracks the current Desktop Rust implementation slice. See the
[user guide](user-guide.md) for product usage, the
[README](../README.md) for quick start, and
[implementation progress](implementation-progress.md) for completed items and
known gaps.

- [x] Native GPUI ADR and superseded Tauri ADR
- [x] Cargo workspace: `domain`, `application`, `contracts`, `infra`, `desktop`
- [x] Read-only repository open + status slice
- [x] Git `--porcelain=2 -z --branch` parser with unit and real-repository tests
- [x] Read-only branches, history, and staged/unstaged file diff queries
- [x] File-level, hunk-level, and changed-line stage/unstage, including multi-hunk and multi-line selection, Shift-click ranges across hunks, and focused-diff keyboard range selection (Up/Down, Shift+Up/Down, Ctrl/Cmd+A) applied as one patch, with Tab/Shift-Tab focus traversal, a visible diff focus outline, basic accessibility roles/labels, a stale-diff fingerprint guard, a pre-write no-final-newline boundary warning, safe discard of unstaged changes, commit, amend, optimistic revision checks, and write serialisation
- [x] Local branch create-and-switch, switch, safe delete with confirmation, and branch-name validation
- [x] Merge local branch; detect paused merge/rebase/cherry-pick/revert state; mark conflicts resolved and use confirmed Continue, Skip (not merge), Quit, and Abort controls; cherry-pick `--allow-empty` for initially empty commits; classify rebase conflict/edit/reword/break/empty pauses with tailored banner guidance, edit a paused reword message in-app, and explicitly keep an empty commit
- [x] Start Rebase onto a local branch with `--empty=drop|keep|stop` handling (clean cherry-picks are reapplied), an in-app interactive todo editor with Pick/Reword/Edit/Squash/Fixup/Fixup -c/Drop/Break/Exec actions and reordering, Cherry-pick a selected non-merge commit or contiguous non-merge first-parent range, or Revert a selected commit, with inline confirmation
- [x] Conflict view with base/ours/theirs index stages, read-only `git diff --cc` combined diff, binary and missing-stage notes, and an advisory leftover-conflict-marker warning
- [x] Take ours / Take theirs conflict actions with confirmation; they only replace the worktree and leave the index unmerged until Mark resolved
- [x] In-app text editing of conflicted worktree files with confirmed Save changes, draft discard, stale-content protection, and unsaved-draft guards
- [x] Native GPUI desktop view with status, branches, history, diff, conflict details, commit, discard, branch, operation controls, a native repository folder chooser (Browse…), and a top-bar REPOSITORY dropdown for switching among previously opened repositories
- [x] GPUI text editor with grapheme-aware selection and cursor movement, Shift+arrow/click selection, double-click word and triple-click line selection, mouse caret placement and drag selection, copy/cut/paste, undo/redo, per-line Home/End, Ctrl/Cmd+Home/End document navigation, automatic caret-line scrolling in multi-line editors, IME marked-range underlining during composition, and the platform input/IME bridge
- [x] App-wide Tab/Shift+Tab focus traversal and Enter/Space activation for buttons, file/branch/history rows, confirmations, toggles, radios, mode tabs and hunk controls, with accessible roles, labels, selected/toggled state, GPUI coverage, and window-level focus recovery to a persistent top-bar action when an active focused control unmounts (real screen-reader playback not yet verified)
- [x] SQLite-backed repository registry and last-repository preference wired into desktop startup, open flows and a welcome-page recent-repositories list: app-data database with migrations, repository register/touch and preference writes on successful opens, automatic restore of a saved repository, canonical-path deduplication for alternate spellings of an existing folder with the first spelling kept verbatim, aliases/paths with open, Rename inline alias editing/clearing and remove actions, missing-folder handling, focus recovery, preference cleanup on removal, file-based registry backup, confirmation-gated restore from current-schema snapshots, and a visible degraded notice when registry access fails
- [x] Runtime i18n with English, 简体中文, 日本語, and 한국어 JSON message catalogs: semantic keys, `{name}` interpolation, English fallback for missing keys, status-bar language buttons with selected state, `ui.locale` SQLite persistence and startup restore, and GPUI tests for switching, persistence, and unsupported-locale fallback (long operation help, action banners, and Git error/status copy are not translated yet)
- [x] Single-instance desktop startup: an app-data lock plus loopback endpoint, a second launch exits before opening the registry or Git and raises the existing window, an optional repository path is forwarded and opened through the normal UI flow, focus-only launches change no state, stale locks are reclaimed, and a request during a running repository operation is refused visibly without queueing
- [ ] Release packaging and automatic updates (spike only): manual Windows x86_64 portable-ZIP packaging/verification scripts, icon assets, a manual release workflow draft and ADR-0004 exist, but the preview is unsigned and the exe still lacks embedded icon/version resources and a GUI subsystem; macOS bundle/signing/notarization is unvalidated and no installer, signing, updater, or published GitHub Release exists
- [x] GPUI interaction tests driven by `VisualTestContext` and real temporary Git repositories
- [ ] Sync and account services
