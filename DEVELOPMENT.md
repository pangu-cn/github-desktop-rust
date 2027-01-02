# Development guide

Guidance for contributors changing Desktop Rust. Project overview and quick
start are in [README.md](README.md); detailed user behavior and limitations are
in [the user guide](docs/user-guide.md). Feature tracking is in the
[status checklist](docs/status-checklist.md) and
[implementation progress](docs/implementation-progress.md).

## Verification commands

Run from the repository root:

```powershell
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo build -p ghd-desktop
```

The same checks run on Windows and macOS in
[the Rust workspace workflow](.github/workflows/rust.yml).

Release packaging is a separate manual workflow described in the
[packaging README](packaging/README.md) and [ADR-0004](docs/adr/0004-release-packaging.md).
The Windows scripts target PowerShell 5.1, use `--locked`, and never delete the
target directory; `.github/workflows/release.yml` is manual-only and does not
replace `rust.yml`.

## Testing

The desktop crate enables GPUI's `test-support` feature for tests. Its
interaction tests drive the real GPUI element tree through `VisualTestContext`
and real temporary Git repositories; they do not need a visible window, a GPU,
or desktop automation. Covered flows:

- type a repository path, Backspace and clipboard paste, then press Enter to open
- select a branch and verify that history follows it
- select a file and switch staged/unstaged diff sides
- Stage, Unstage, commit a multi-paragraph message, then amend
- Select a modified text file with two separated hunks; verify each Unstaged
  hunk header offers **Stage hunk**, stage the first hunk and verify only it
  reaches the index while the worktree is unchanged. Stage the second hunk and
  verify the view switches to the Staged diff with **Unstage hunk** buttons;
  unstage one hunk and then the other, checking the index/worktree/status and
  the automatic switch back to the Unstaged diff
- Real-repository tests verify that a remembered diff fingerprint rejects a
  changed worktree without writing the index, out-of-range hunks and
  unstage calls without staged changes are rejected, binary and added files
  are outside the hunk slice, and a CRLF/no-final-newline hunk stages with its
  original bytes preserved
- Select several hunks in a three-hunk diff, discover that selecting again or
  **Clear selection** clears the batch, then **Stage selected hunks** and
  verify only those hunks reach the index and the worktree is unchanged.
  Verify that switching the diff side or refreshing clears a pending selection,
  stage the remaining hunk, then select and **Unstage selected hunks** to leave
  only the unselected hunk staged
- Select a modified text file with three separated hunks; verify
  changed lines have checkboxes while context lines do not, that selecting a
  line replaces a hunk selection and vice versa, and that toggling or clearing
  removes the batch. **Stage selected lines** for additions in two hunks,
  verify that the old lines remain and only those additions reach the index;
  check refresh and diff-side switching clear line selection, then select every
  remaining changed line and finish staging. Select one addition and one
  deletion in the staged diff, **Unstage selected lines**, and verify only
  those changes are reversed while unselected staged changes and the worktree
  remain intact
- In a three-hunk diff, click a middle changed line, then Shift-click a later
  line: verify every changed line between them is selected and the button count
  includes that range. Shift-click an earlier line to move the far endpoint
  across the anchor, then clear the selection and Shift-click without an anchor
  to verify it acts like a normal click. Stage a Shift-selected range and verify
  only that range reaches the index; refresh, diff-side switch, hunk selection,
  clearing, and a write reload clear both the selection and its anchor
- Click a changed line to focus the diff, then press Down/Up: verify each key
  selects one adjacent changed line and clamps at the first/last changed line;
  press Shift+Down/Shift+Up to extend and shrink the range while the anchor
  stays fixed. Press Ctrl+A (Cmd+A on macOS) in an overflowing diff: verify all
  changed lines are selected, any hunk selection is cleared, and the last target
  scrolls into view. Clear the selection, verify Down selects the first changed
  line and scrolls back, and verify arrow keys in the path or commit-message
  input do not change diff selection
- In the shared text editor, verify Shift+Left/Right/Up/Down/Home/End and
  Shift-click selection, per-line Home/End, Up/Down with a remembered column,
  mouse click and drag caret placement, Ctrl/Cmd+A, copy/cut, selection-aware
  paste, and undo/redo. Include Unicode and multi-line input, single-line
  newline flattening, an external value replacement clearing undo history, and
  the same core editor behavior in a conflict editor
- Double-click a word to verify its Unicode word segment is selected without
  splitting graphemes; triple-click to verify the whole line, including LF or
  CRLF terminators. Verify Ctrl/Cmd+Home/End move to document edges and that
  Shift+Ctrl/Cmd+Home/End extends the selection from the fixed anchor
- In a short multi-line editor with content taller than its viewport, move the
  caret with arrows and Ctrl/Cmd+Home/End, then insert a new final line; verify
  the caret line scrolls into view with minimal movement. Repeat in the
  conflict editor, commit message, and rebase message editors
- Start a real IME composition and verify that only the marked composing text is
  underlined, including multi-line input and mixed-width text; commit and cancel
  compositions to check that the underline follows the range and disappears.
  Synthetic GPUI text-input hooks are not a substitute for real IME validation
- Press Tab from the focused repository path and verify focus moves through
  Open/Refresh, the branch-name input and branch actions, file and history rows
  and their actions, diff mode/hunk controls, the diff area, commit message,
  Amend, Commit, and wraps to the path; Shift+Tab reverses the order. Type into
  text inputs or activate focused controls with Enter/Space to prove that the
  intended control receives input. Verify focused buttons/rows/toggles have
  accessible roles/labels and selected/toggled state, disabled controls stay
  focusable but do nothing, and the diff Group name/description, changed-line
  CheckBox labels/toggled state, active descendant, and TextInput labels are
  present. Changed-line checkboxes use the diff selection keys rather than
  individual Tab stops; hunk Select/Stage controls are Tab stops
- Cancel and confirm an inline Discard confirmation from the keyboard and verify
  that after its focused button unmounts focus returns to Refresh repository
  while a repository is open. Verify the no-repository recovery target is Open
  repository when a focused control on the welcome page unmounts; recent-list
  removal should still prefer the next row's Open button
- Open a modified text file whose last line has no final newline and select
  only one side of its replacement: verify the selection bar warns about the
  no-final-newline boundary and clicking **Stage selected lines** is rejected
  locally without changing the index. Include the paired change and verify the
  warning disappears and staging succeeds; repeat the unpaired/paired flow on
  the staged diff with **Unstage selected lines** and verify the worktree bytes
  remain unchanged
- Real-repository line tests verify one-patch stage and unstage for mixed
  additions/deletions across hunks, unselected lines kept as context, stale
  fingerprints rejected, empty/out-of-range/context selections refused, a
  full replacement unstaged by selecting both lines, CRLF bytes and missing
  final newlines preserved, and an unselected no-newline boundary refused
- Switch focus among the path, branch-name, and commit-message editors and
  verify keystrokes stay in the focused editor; paste a CRLF multi-line commit
  message from the clipboard and verify its normalized subject/body
- Discard only after confirmation/cancel, preserve staged content, delete only
  the selected untracked file, and verify that staged-only rows lose the button
- Create a local branch with Enter, switch back through Checkout, then cancel
  and confirm Delete; verify HEAD, branch list, history, revision, and input clearing
- Trigger a merge conflict, verify Continue is a no-op while conflicts remain,
  mark the resolved file, Continue to a two-parent merge commit; separately
  cancel and confirm Abort and verify the pre-merge file/HEAD are restored
- Continue a two-conflict rebase through both Mark resolved steps and verify
  both rewritten commits; verify a normal Commit click is a no-op during an
  operation, and separately cancel and confirm Rebase Abort
- Continue a conflicted cherry-pick and a conflicted revert through the banner
  and verify their new commit and restored operation state
- Skip a conflicted cherry-pick step after cancelling once to verify the
  worktree and operation are untouched; confirm Skip, then verify the conflict
  and cherry-pick state are cleared without a new commit. Quit a paused merge
  after cancelling once, then confirm and verify the merge state is gone while
  HEAD, the unmerged index, conflict status, and worktree text are unchanged;
  verify Merge has no Skip button
- Toggle the Cherry-pick `--allow-empty` option in the selected-commit panel,
  confirm the pending operation records it, and verify Git creates a commit
  with no tree change and the original subject for an initially empty commit
- Click a middle commit normally, Shift-click an older ancestor to select an
  oldest-to-newest range, verify the range summary, range button, and hidden
  Revert action, and verify cancelling confirmation keeps the range; enable
  `--allow-empty` and confirm the range, then verify both commits are applied
  in order, only those commits change files, and the source branch stays
  unchanged
- Select another local branch and confirm/cancel **Rebase onto**; verify the
  confirmation performs no Git write until Confirm, then the current branch is
  cleanly replayed onto the selected tip
- Select **Drop**, **Keep**, and **Stop** for a replayed commit that becomes
  empty; verify each choice reaches the confirmation, Cancel keeps the chosen
  mode, and a Stop rebase leaves a clean paused state. Verify the **Empty
  commit stopped** banner offers **Keep empty & continue**, which creates an
  empty commit with the original message and author and continues; an ordinary
  Continue at that pause drops the empty commit instead
- Open repositories paused by a Git interactive rebase at `edit`, `break`, and
  failed-`reword` steps; verify the banner identifies each reason, hides Skip,
  and Continue completes the edit/break paths. At a reword pause, verify the
  in-app message editor is seeded from Git's prepared message, an empty
  message is rejected locally without touching Git, the draft survives
  **Refresh**, and **Apply message & continue** replaces the reworded subject
  and completes the rebase
- Choose **Edit todo...** for a selected local target; verify the editor lists
  pending commits oldest-first, Cancel leaves HEAD/index/worktree unchanged,
  and each action badge cycles through Pick, Reword, Edit, Squash, Fixup,
  Fixup -c, Drop, Break, Exec and back. Verify a leading Fixup is rejected locally without running Git, Up/Down
  reorders rows, and Start applies a reordered Pick/reorder/Fixup plan to the
  expected final subjects, tree contents, and clean branch state
- Start an in-app todo plan with Reword → Edit → Reword; verify Start returns a
  Reword pause (no Git error), **Apply message & continue** reaches the Edit
  pause, Continue reaches the second Reword pause, and applying its message
  completes with both reworded subjects, the editable middle commit, and the
  updated branch
- In the todo editor choose **Squash** for a middle commit and verify a leading
  Squash is rejected locally without running Git. Start a Pick → Squash → Pick
  plan; verify the **Paused for squash** banner shows **SQUASH MESSAGE** seeded
  with Git's combined message and no Skip button, an empty message is rejected
  locally, and **Apply message & continue** folds the staged changes into the
  previous commit with the edited message, completes the remaining Pick, and
  leaves the expected subjects, file contents, clean worktree, and branch
- In the todo editor choose **Fixup -c** for a middle commit and verify the
  banner shows **Paused for fixup message**, **FIXUP MESSAGE** is seeded from
  Git's message for the fixup commit, the previous message is commented out,
  and Skip is hidden. Verify a whitespace-only message is rejected locally and
  **Apply message & continue** folds the staged changes into the previous
  commit with the edited message, preserves the previous commit's author, and
  completes the remaining Pick with the expected history and clean branch
- Choose **Break** for a middle commit in the todo editor and verify the banner
  says **Paused at break**, hides Skip, shows no message editor, and has the
  selected commit already replayed while the later commit has not run. Click
  Continue and verify the remaining Pick runs and the branch is clean and
  attached. Real-repository tests also cover Break on the final commit, which
  pauses before Continue finalizes the branch
- Choose **Exec** for a middle commit and verify a row-local **SHELL COMMAND**
  field appears. Start with an empty command and verify local `invalid_input`
  without a Git write; enter a benign command such as `git branch <marker>`,
  move its row with Up/Down and verify the command stays with its commit; start
  and verify the command runs after that commit and before the next Pick, with
  the marker pointing at the expected commit. Also start a plan whose command
  fails (`false`), verify the **Exec command failed** banner shows the command
  and hides Skip, and verify Continue runs the remaining Pick without rerunning
  the failed command
- Real-repository rebase-todo tests verify pending-plan order and OID-list
  validation (empty, missing, duplicate, leading Fixup/Squash, merge history),
  reorder plus Drop, Fixup folding, the Reword/Edit/Reword pause chain,
  separated and consecutive Squash groups (including custom messages,
  author/tree preservation, grouped pause behavior), a Squash conflict resolved
  through Mark resolved into the message pause, and selected
  `--empty=keep|stop` behavior through the interactive plan; they also verify
  todo Break pauses after the selected commit and after the final commit, and
  separated/conflicting `fixup -c` steps use custom messages with author and
  tree preservation; they also verify empty/newline/stray exec commands are
  rejected, a successful Exec command runs after the selected commit, and an
  Exec failure pauses and resumes on Continue
- Select a commit in another branch's history and confirm **Cherry-pick**;
  select an older current-branch commit and confirm **Revert**; verify each new
  commit, history reload, and that the source branch is unchanged
- Select a conflicted file and verify the base/ours/theirs stage panel and
  marker warning, refresh after editing the worktree to clear the warning,
  then mark resolved and verify the panel switches to the staged diff
- Switch the same conflict panel to **Combined diff** and verify the
  `git diff --cc` hunk header and two-parent prefixes render; switching back
  and forth performs no Git command and publishes no new revision
- Take ours, cancel once to verify the worktree is untouched, then confirm and
  verify the worktree equals ours while the index remains unmerged; take
  theirs, Mark resolved, and continue the merge
- Edit a conflicted file in the in-app editor and verify unsaved text is only
  a draft; a dirty draft blocks Refresh and Take side. Save changes requires
  confirmation, cancelling preserves the draft, Discard restores the
  worktree baseline, and a confirmed save updates the worktree while the file
  stays unmerged until Mark resolved; Continue then commits the edited text
- Make an external edit after the conflict text loaded, confirm Save changes,
  verify `stale_state` refreshes the view without erasing the draft, and retry
  explicitly against the refreshed baseline; verify a binary worktree conflict
  does not open the text editor
- click a disabled Commit without staging (no-op), and submit whitespace-only
  commit messages (local validation, no new snapshot)
- make an external change so a commit is stale; verify the error is shown, the
  real Git state is refreshed, and the failed write is not automatically replayed
- Open a repository, close and restart the app without a command-line path, and
  verify it reopens the last repository from the SQLite registry. Pass an
  explicit path and verify it takes precedence, and check that the registry has
  one row for the path with a fresh `last_opened_at` plus a matching
  `ui.last_repository` preference. If the app-data database cannot be opened or
  written, verify repository actions still work and `registry_unavailable` is
  shown
- Open the welcome page with at least two saved repositories and verify the
  Recent repositories list is in most-recent activity order, shows each alias
  or folder name and path, and opens a valid entry with pointer and Tab/Enter.
  Verify focus moves to the persistent top-bar Open button. Mark a saved folder
  missing and verify the entry stays listed as Folder not found, Open refuses
  with `recent_repository_unavailable` without changing the repository, and
  Remove clears the row and any matching `ui.last_repository` preference.
  Verify focus moves to the next row's Open button, or to the top-bar Open
  button after the list becomes empty.
- On the recent-repositories list, activate Rename by keyboard and verify the
  alias editor is prefilled and focused. Save a value with surrounding
  whitespace using Enter, reopen it and cancel a modified draft, then clear the
  field and use Save alias to restore the folder-name title. Verify the alias
  survives reopening the registry, Save/Cancel focus returns to the row's
  Rename action, and Cancel never changes the saved alias
- Activate Browse for repository folder and verify the native chooser allows only
  one directory. Cancel it and verify the typed path is unchanged; activate
  Browse again while the chooser is pending and verify no second chooser opens.
  Select a repository and verify the path is filled and the repository opens
  while focus remains on Browse. While a chooser is pending, verify Open,
  Refresh and Browse are disabled with an explanatory description
- On the welcome page use Back up registry… to save a SQLite snapshot. Change the
  live registry, then use Restore backup… and verify the confirmation names the
  chosen file. Cancel must leave records, aliases, and preferences unchanged;
  Confirm must restore the snapshot and refresh the recent list, with focus back
  on Restore registry backup. Verify malformed, missing-table, or newer-schema
  files show an error without changing the usable live registry
- With at least two saved repositories, open the top-bar REPOSITORY switcher.
  Verify the menu appears below the button in most-recent order, shows each
  alias or folder name and path, and marks a missing folder. Choose a row and
  verify that repository opens, the menu closes, and the chosen entry moves to
  the front. Verify Escape and clicking outside close the menu without changing
  the current repository or path, that the trigger reports expanded/collapsed
  state, and that Tab/Enter reaches and chooses the menu rows. While the folder
  chooser is pending, verify the trigger is disabled. With no saved
  repositories, verify the menu shows its empty-state text and still closes
- Use the status-bar language buttons to switch between English, 简体中文,
  日本語, and 한국어. Verify headings, buttons, empty states, shared labels and
  dynamic accessible names (recent repository buttons, branch/commit counts,
  file/diff labels) update immediately, the active language reports selected,
  and `ui.locale` is written to the registry. Restart and verify the language is
  restored; set an unsupported `ui.locale` value and verify English is used.
  Check that operation banners, confirmation strips, the rebase todo guide and
  conflict help switch languages, and that remaining English copy outside the
  catalog (registry/recent-repository errors, staging status text, parts of
  diff help) stays readable rather than blank.
- Single-instance check: start the app once, then start a second process with
  no arguments. Verify the second process exits without a second window and the
  first window stays open. Start a second process with a repository path while
  another repository is open: the existing window should open the requested
  path and the registry should record it. With no argument, the path and
  repository must stay unchanged. While a repository operation is running,
  start a second process with a path: verify the visible `repository_busy`
  error names that path and the current path/repository do not change (the
  request is refused, not queued). Kill the first process and start again to
  check the stale lock is reclaimed. Also verify losing the existing window is
  brought forward, and restore it if it was minimised.

The SQLite registry tests cover transactional migrations and rollback, reopen
persistence, repository CRUD/duplicate path handling/alias/recent ordering,
preference updates, backup snapshots, snapshot restore and rejection of invalid snapshots, and schema secrecy. They are unit and
integration tests in `ghd-infra`. The desktop opens this database at startup,
restores the saved repository when it is still present, registers and touches
repositories on successful opens, and shows a visible notice if storage fails.
GPUI tests cover save/reopen, startup preference precedence, no-registry
degradation, write-failure reporting, recent-list open with focus handoff,
missing-path refusal/removal/preference cleanup, recent-list focus handoff,
window-level focus recovery after an inline confirmation unmounts, inline
alias saving/cancelling/clearing with focus return, simulated native folder
selection (directory-only options, cancellation, duplicate-prompt guard and
selected-folder open), registry backup/restore with confirmation and
cancellation, and the top-bar REPOSITORY switcher (recent ordering, opening a
selection, Escape and backdrop close without changes, and keyboard Tab/Enter
selection). A recent-repository list, alias editing, and registry
backup/restore are available on the welcome page.

The desktop i18n unit tests assert that every locale catalog has exactly the
English key set, non-empty values, and the same `{name}` placeholders per key;
they also cover locale tag parsing and interpolation. GPUI tests switch across
English, zh-CN, ja and ko, check the registry preference is written immediately,
restore a saved locale at startup, and fall back to English for an unsupported
preference. English catalog values mirror the pre-i18n literals, so the default
UI and existing English assertions stay unchanged.

The `single_instance` unit tests cover loopback message forwarding, focus-only
messages, a wrong token being rejected, stale/unreadable lock replacement,
relative path absolutisation, lock ownership on drop, and release after the
primary is dropped. Two GPUI tests cover applying a forwarded path through the
normal open flow and leaving path/repository/error alone for focus-only and
`working` requests. `cargo test -p ghd-desktop instance` runs these alongside
the existing repository-switcher tests. A disposable real two-process smoke
check is recorded in [implementation progress](docs/implementation-progress.md);
it redirects `LOCALAPPDATA`/`APPDATA` to a temp profile and must never use the
live registry.

CI runs the same `cargo test --workspace` command on Windows and macOS. The
repository uses SHA-256 object IDs, so the workflow uses
`actions/checkout@v7.0.1`; earlier `v4` runs failed in Checkout before tests
started. On `fd0628c`, Checkout passes on both runners. The Windows
`Test workspace` failure compared an 8.3 short temp path (`RUNNER~1`) with Git's
long path (`runneradmin`) in two GPUI tests; registry path identity now
canonicalises existing paths for the comparison key (the stored spelling stays
verbatim) and the tests compare canonical paths. The macOS `Lint` failure was
the Windows-only `CREATE_NO_WINDOW` constant being unused, now gated with
`#[cfg(windows)]`. After that push Windows CI and the macOS Lint step pass; the
macOS `Test workspace` step then failed in three GPUI rebase tests whose
temporary `GIT_SEQUENCE_EDITOR` scripts used GNU-only `sed -i` (BSD sed rejects
it). Those scripts, plus four identical helpers in the infra rebase tests, now
use POSIX `awk` with a temporary file and rename. CI is green on `22c5009`
([run #7](https://github.com/pangu-cn/github-desktop-rust/actions/runs/53270105139)):
Windows and macOS each pass format, lint, test workspace and the native build.
GPUI's `test-support` dependency requires `proptest 1.12.0`; if a
Cargo mirror has a stale index and cannot resolve it, temporarily fetch from
crates.io or update the mirror. Real-window UIA checks on 2027-01-02 covered
the native save/open/folder dialogs, restore cancel/confirm, opening a recent
repository, Tab traversal, clipboard-paste commit and mouse drag selection (see
[implementation progress](docs/implementation-progress.md)); real IME
composition and screen-reader playback remain manual follow-ups.

## Architecture

- `crates/domain` — pure domain models and validation (`RepositoryKey`, `GitPath`, branch, commit, diff, and status models), plus remote operation/outcome/failure models and argument guards
- `crates/application` — `RepositoryService`, `RepositoryCoordinator`, write preconditions/optimistic revision validation, the `GitEngine` port (including default-method fetch/pull/push), and remote sync use cases
- `crates/contracts` — serializable view models (including remote sync results) and `CommandError` boundary types
- `crates/infra` — system Git CLI adapter (including remote commands), parsers, remote error classification/redaction, read-only SSH public-key discovery, real-repository integration tests, and the SQLite repository-registry/preferences persistence layer wired into desktop startup/open flows
- `apps/desktop` — the GPUI native application: layout, event handling, focus, text editing, app-wide keyboard/accessibility activation, runtime i18n (`src/i18n.rs` plus `locales/*.json`), and single-instance coordination (`src/single_instance.rs`)
- `docs` — architecture decisions, migration plan, roadmap, parity matrix, and implementation progress

The GPUI event handlers validate local input, run Git use cases on a Tokio
worker runtime, and update only the UI thread through GPUI entity updates.
`RepositoryView.revision` remains the optimistic concurrency token. A failed
write is never retried: the UI reads the real repository state from Git, shows
the error, and leaves the next action to the user.

## Localization

The UI uses `apps/desktop/src/i18n.rs` with one flat JSON catalog per locale in
`apps/desktop/locales/` (`en.json`, `zh-CN.json`, `ja.json`, `ko.json`). Use
`t("semantic.key")` for static messages and `tf("key", &[("name", value)])` for
`{name}` placeholders. `t_for`/`tf_for` take an explicit `Locale` for tests.
A message missing from the active locale falls back to English; a key missing
from English renders the key. Do not concatenate translated fragments: give the
whole sentence a key and pass the values as placeholders.

To add a message, add the key to every catalog with identical placeholder
names; the `i18n::tests` suite fails on a missing/extra key, an empty value, or
a placeholder mismatch. To add a language, add a `Locale` variant (tag and
native name), a loader arm in `catalog()`, and `locales/<tag>.json`. The
language buttons are generated from `Locale::ALL`.

The persisted preference is `ui.locale` in the SQLite registry. Startup prefers
that value and otherwise parses `LC_ALL`, `LC_MESSAGES`, `LANG`, and `LANGUAGE`;
unsupported values (including Traditional Chinese platform locales, which are
not yet offered) fall back to English. The catalogs (480 keys per locale) cover
the top bar, repository switcher, welcome/recent/registry-backup surfaces,
branch sidebar, Changes/History headings, diff and commit panel chrome, shared
button labels, operation banners and pause explanations, confirmation strips,
rebase todo guidance, conflict editing guidance, commit/branch/discard prompts
and common disabled reasons. Remaining English copy includes
registry/recent-repository/alias/backup errors and native dialogs, repository
open/refresh errors, staging/discard status text, some branch/operation start
status and commit-range help text, and parts of diff keyboard help/accessible
names; zh-CN/ja/ko translations have not been reviewed by native speakers. See
[ADR-0003](docs/adr/0003-runtime-i18n.md) and the known-boundary entry in
[implementation progress](docs/implementation-progress.md).

## Single instance

`apps/desktop/src/single_instance.rs` owns coordination and has no GUI imports.
The first process binds a loopback `127.0.0.1:0` listener and atomically writes
`single-instance.lock` (port plus a per-process token) in the app-data
directory. Later launches send a newline-delimited JSON `{token, path}` to that
endpoint and exit 0 without opening the registry, creating a window, or running
Git; `main` acquires the endpoint before opening the registry. The UI thread
polls the queue, calls `Window::activate_window()` on the stored
`AnyWindowHandle`, and for a path sets the path model and reuses
`open_repository`. Stale locks are reclaimed only after a refused connection,
an unreadable lock after retries, or a rejected token, and only if the file
contents still match what was observed. While `working`, a forwarded path is
refused with `repository_busy` rather than queued. See
[ADR-0006](docs/adr/0006-single-instance.md) for rationale and limits.

## Release packaging spike

`packaging/windows/package-release.ps1` builds (unless `-SkipBuild`), stages
`ghd-desktop.exe`, `LICENSE`, and the rendered `packaging/windows/README.txt`,
then writes a deterministic portable zip plus `.sha256` sidecar and runs
`verify-release.ps1` (checksum, archive paths, PE machine, LICENSE, README
placeholder, temporary extraction). On Windows this was exercised against
`cargo build --release --locked -p ghd-desktop`; see
[ADR-0004](docs/adr/0004-release-packaging.md) for the measured results and the
remaining gaps. It is an **unsigned portable preview**, not a release.

`packaging/macos/bundle.sh` lays out an unsigned `Desktop Rust.app` skeleton and
`sign-and-notarize.sh` is an unvalidated Developer ID/notarytool/stapler draft;
neither has been run on macOS, and no universal binary, signing, notarization,
installer, or updater exists. `.github/workflows/release.yml` is manual-only
(`workflow_dispatch`): the Windows job packages and uploads the zip, and the
macOS job is opt-in and explicitly unverified. Neither creates a GitHub
Release. `packaging/icons/` holds generated ICO/ICNS/PNG files; only the ICNS
is attached to the macOS skeleton, and the ICO is not embedded in the Windows
exe.

## Remote Git foundation

`crates/domain/src/remote.rs`, the remote views in `ghd-contracts`, the
`RepositoryService::{fetch_remote, pull_branch, push_branch}` use cases, and the
default-method `GitEngine::{fetch, pull, push}` implementation in
`crates/infra/src/git_cli.rs` form a library-only slice; no desktop UI calls it
yet. Pull is `--ff-only` only; push never forces or deletes; callers pass
`(Some(remote), Some(branch))` explicitly or `(None, None)` to use the
configured upstream. Failures are `AppError::Remote` with the stable
`remote_*` codes and redacted, bounded messages; the adapter never replays a
command. `ghd_infra::ssh_keys` only discovers `*.pub` files and private-key
existence under the SSH directory (it never reads key contents or generates
keys). See [ADR-0005](docs/adr/0005-ssh-remote-foundation.md) for exact
verification, argument guards, and the missing real-SSH/HTTPS, keygen,
progress/cancel, and UI work.

## Contracts

`ghd-contracts` contains Rust view models and serde camelCase wire shapes used by
the application boundary and tests. There are no generated TypeScript bindings
or JavaScript build outputs after the GPUI migration.
