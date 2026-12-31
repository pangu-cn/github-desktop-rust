
# sponsored placement

# 赞助位

## This project is sponsored by UFLY AI.

## 本项目由UFLY AI赞助支持 

[UFLY AI](https://uflyai.com/register?aff=S5354RMSS46W)

- 0.05x deppseek v4.1-flash-1214. value for money.
- 0.15x deppseek v4.1-flash-1214. The official transit station is upstream.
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

There is **no WebView, Tauri, Electron, browser runtime, Node.js/npm toolchain,
or TypeScript UI** in the desktop delivery path. The desktop binary, the view,
and the business logic are all Rust. See
[ADR-0002](docs/adr/0002-gpui-native-desktop.md) for the GUI decision.

## Current status

- [x] Native GPUI ADR and superseded Tauri ADR
- [x] Cargo workspace: `domain`, `application`, `contracts`, `infra`, `desktop`
- [x] Read-only repository open + status slice
- [x] Git `--porcelain=2 -z --branch` parser with unit and real-repository tests
- [x] Read-only branches, history, and staged/unstaged file diff queries
- [x] File-level, hunk-level, and changed-line stage/unstage, including multi-hunk and multi-line selection applied as one patch, with a stale-diff fingerprint guard, safe discard of unstaged changes, commit, amend, optimistic revision checks, and write serialisation
- [x] Local branch create-and-switch, switch, safe delete with confirmation, and branch-name validation
- [x] Merge local branch; detect paused merge/rebase/cherry-pick/revert state; mark conflicts resolved and use confirmed Continue, Skip (not merge), Quit, and Abort controls; cherry-pick `--allow-empty` for initially empty commits; classify rebase conflict/edit/reword/break/empty pauses with tailored banner guidance, edit a paused reword message in-app, and explicitly keep an empty commit
- [x] Start Rebase onto a local branch with `--empty=drop|keep|stop` handling (clean cherry-picks are reapplied), an in-app interactive todo editor with Pick/Reword/Edit/Squash/Fixup/Drop actions and reordering, Cherry-pick a selected non-merge commit or contiguous non-merge first-parent range, or Revert a selected commit, with inline confirmation
- [x] Conflict view with base/ours/theirs index stages, read-only `git diff --cc` combined diff, binary and missing-stage notes, and an advisory leftover-conflict-marker warning
- [x] Take ours / Take theirs conflict actions with confirmation; they only replace the worktree and leave the index unmerged until Mark resolved
- [x] In-app text editing of conflicted worktree files with confirmed Save changes, draft discard, stale-content protection, and unsaved-draft guards
- [x] Native GPUI desktop view with status, branches, history, diff, conflict details, commit, discard, branch, and operation controls
- [x] GPUI text editor with cursor movement, deletion, Unicode grapheme handling, clipboard paste, and the platform input/IME bridge
- [x] GPUI interaction tests driven by `VisualTestContext` and real temporary Git repositories
- [ ] SQLite-backed repository registry, sync, and account services

See [implementation progress](docs/implementation-progress.md) for completed items
and known gaps. Current decisions and design material:

- [Architecture decision: GPUI native desktop](docs/adr/0002-gpui-native-desktop.md)
- [Rust migration plan](docs/rust-migration-plan.md) — historical analysis; its Tauri/WebView UI parts are superseded by ADR-0002
- [Business layer in Rust](docs/rust-business-layer.md)
- [Electron capabilities → desktop shell map](docs/electron-to-rust-shell-map.md) — Tauri-era checklist kept for planning reference
- [Implementation roadmap](docs/implementation-roadmap.md)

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

In the native window, enter the path of a local Git repository in the top bar
and select **Open** (or press Enter while the path field is focused). Select a
branch to browse its history and select a changed file to read its patch. Use
**Stage** / **Unstage** on a file, then enter a commit message and select
**Commit staged changes**; **Amend last commit** reuses the staged index (or
just rewrites the message when nothing is staged). **Discard** asks for inline
confirmation and discards only that file's unstaged changes: tracked files are
restored from the staged index (staged content is kept), while an untracked
file is permanently deleted.

For a modified text file, each hunk header in the **Unstaged** diff offers
**Stage hunk** and each hunk in the **Staged** diff offers **Unstage hunk**.
These actions update only the selected hunk in the index and leave the
working-tree file untouched. The app remembers a fingerprint of the diff it
displayed and rejects the action if the fresh diff no longer matches, rather
than staging a different hunk. Hunk actions are not offered for
added/deleted/renamed/copied/type-changed, untracked, conflicted, or binary
entries.

Each hunk header also offers **Select** / **Selected**. With one or more hunks
selected, a bar above the diff shows the count and offers **Stage selected
hunks (N)** (or **Unstage selected hunks (N)**) and **Clear selection**.
Selected hunks are submitted as one ordered, deduplicated patch, so earlier
selections cannot shift later hunk positions. The selection is cleared when
the file, diff side, or refresh reloads the diff and after any diff write.

Every added or removed line in a modified file's diff also has a checkbox.
Clicking one switches the bar to line mode: **Stage selected lines (N)** or
**Unstage selected lines (N)**. Hunk and line selection are mutually
exclusive; selecting the other kind replaces the current selection. A selected
addition is staged without its adjacent deletion, and a selected deletion is
staged without its adjacent addition; unselected changes remain in the index.
Line selections may span hunks and are applied as one recomputed patch.
Switching the file or diff side, refreshing, clearing, or any write reload
clears line selection too. A line selection that would rewrite an unselected
no-final-newline boundary (for example adding a line after an unselected last
line without a newline) is rejected rather than altering that boundary; select
the paired change or the whole hunk instead.

Local branches can be managed from the Branches panel. Enter a name under the
list and press Enter or **Create**: a new local branch is created at HEAD and
checked out. Select another local branch to reveal **Checkout** and **Delete**.
Deletion requires inline confirmation and uses Git safe-delete semantics; an
unmerged or checked-out branch is refused, never force-deleted. Remote branches
are read-only, branch creation requires a first commit, and names are validated
in the Rust application layer before Git runs.

To merge, select another local branch and select **Merge**. A clean merge is
completed by Git. On conflicts, or for any paused merge, rebase, cherry-pick, or
revert, an operation banner appears with the conflict count: edit the file in
your own editor, select **Mark resolved** for each conflicted file, then select
**Continue merge**, **Continue rebase**, **Continue cherry-pick**, or
**Continue revert**. Continue stays disabled until no conflicted file remains.
For a multi-commit rebase or cherry-pick, Continue advances to the next conflict
or completes the sequence. The banner also offers **Skip {label} step** (rebase,
cherry-pick, and revert only; Merge has no skip), **Quit {label}**, and
**Abort {label}**; each writes only after inline confirmation and Cancel leaves
the operation untouched. Abort restores the pre-operation working tree and
HEAD. Skip asks Git to drop the current patch or commit and continue, so it may
discard conflict edits and may stop again on a later conflict. Quit forgets the
operation state **without** restoring the pre-operation state: it leaves the
index and working tree as-is (including conflicts or staged changes), and for
a rebase HEAD stays where it is, usually detached, instead of returning to the
original branch. After Quit, the app no longer offers Continue or Abort;
recover or finish with Git CLI.
Skip is not offered at the rebase `edit`, `reword`, or `break` pauses
described below because Git's `--skip` does not drop the current commit there;
the application rejects that call as well.

To start another operation, select a local branch that is not current to reveal
**Rebase onto**, or select a commit row in History to reveal **Cherry-pick** and
**Revert**. Each action first shows an inline confirmation; Cancel leaves Git
untouched, and Confirm starts the command on the current branch. Git refuses a
start when local changes would be overwritten, and that error is shown without
automatic retry. If the command pauses on conflicts, the same operation banner
controls appear.

Starting **Rebase onto** also lets you choose how a replayed commit that becomes
empty is handled: **Drop** (the default), **Keep**, or **Stop**. The app passes
`--empty=drop|keep|stop` together with `--reapply-cherry-picks`, so a commit Git
recognizes as already applied upstream is replayed and then handled by the
selected mode: Drop drops it, Keep keeps it, and Stop lets you choose at the
pause. Git's `--empty=keep` does not cover a commit that becomes empty after a
conflict is resolved; when the resolved index equals HEAD the banner classifies
it as an **Empty commit stopped** and you can still choose Keep or Continue.

The rebase banner reports the pause reason, with conflicts taking precedence:

For an interactive plan, select a non-current local branch and choose
**Edit todo...** next to **Rebase onto**. The app reads the pending commits for
`target..HEAD` oldest-to-newest (1–50), lists each with an action badge, and
lets you cycle **Pick → Reword → Edit → Squash → Fixup → Drop** and move rows with
**Up**/**Down**. **Cancel** closes the editor without running Git. **Start
interactive rebase** validates the todo against a fresh linear commit list,
then runs `git rebase --interactive` with the ordered plan installed through
`GIT_SEQUENCE_EDITOR`; the selected Drop/Keep/Stop empty-commit mode and
`--reapply-cherry-picks` are applied too. Each **Reword** pauses for the message
editor with Git's prepared message, and each **Squash** pauses for the combined
message (consecutive `squash` instructions are grouped by Git into one message
pause). **Edit** leaves a normal edit pause; conflicts and other stops use the
operation banner. The plan editor rejects merge or non-linear pending histories,
more than 50 commits, missing or duplicated commit ids, and a **Fixup** or
**Squash** without a preceding kept commit. A plan with every commit set to
**Drop** moves the branch to the target.

- **Conflict**: resolve conflicted files, **Mark resolved**, then Continue.
  Continue stays disabled while any conflict remains.
- **Paused for edit**: an interactive `edit` step already applied the commit at
  HEAD. Review or edit files with your own editor, stage any changes, then
  Continue (Git amends the edited commit); Abort returns to the pre-rebase
  branch.
- **Paused at break**: inspect the repository, then Continue to resume.
- **Paused for reword**: Git's message editor did not finish. The in-app
  **REWORD MESSAGE** editor starts with Git's prepared message; edit it and
  select **Apply message & continue** to replace only the commit message (the
  commit's tree and author stay unchanged) and resume. The draft survives a
  refresh of the same pause.
- **Paused for squash**: Git has staged the squash result. The in-app
  **SQUASH MESSAGE** editor starts with Git's prepared combined message (the
  `#` comment lines are removed when applied); edit it and select **Apply
  message & continue** to fold the staged changes into the previous commit,
  preserve the first commit's author, and resume. The draft survives a refresh
  of the same pause. Consecutive `squash` instructions pause once for the whole
  group. At a squash stop Skip is hidden; if a squash commit conflicts, resolve
  it and **Mark resolved** to reach this message editor, and use Abort to
  restore the pre-rebase branch.
- **Empty commit stopped**: there is no conflict and nothing staged. Continue
  or Skip drops the empty commit and continues. **Keep empty & continue**
  creates an empty commit from the stopped commit's message and author, then
  resumes.
- **Other**: for example, a resolved conflict with staged changes waiting for
  Continue, which the generic banner explains.

`Stop` commonly returns Git's non-zero empty-commit exit. The classic **Rebase
onto** flow shows that Git error and the paused rebase banner together, while
an app-started interactive plan returns the paused view directly; in both cases
nothing is committed until you choose. The app recognizes `edit`, `reword`,
`squash`, and `break` pauses from interactive rebases started here or with Git
CLI and uses Git's state files to distinguish them from conflicts and automatic
empty-commit stops. At a reword or squash pause, the banner provides the
message editor and the **Apply message & continue** action. At an edit stop
there is still no generic in-app file editor or amend action; use Git CLI or
your own editor for those changes.

For a Cherry-pick range, click one commit normally and then **Shift-click**
another commit in the same history list. The selected endpoints and every
intermediate commit must form one contiguous non-merge first-parent chain;
the oldest-to-newest range is highlighted and the action becomes **Cherry-pick
range (N)**. Revert is hidden while a range is selected, and a normal click
replaces the range with a single selection. Shift-clicking a merge commit,
across a merge, a gap, or a non-ancestor is rejected with an inline message
while the previous selection is kept. Ranges are limited to the loaded history
and at most 50 commits. Git receives the validated OID list in oldest-to-newest
order and pauses on conflicts through the existing Continue/Skip/Quit/Abort
controls.

For Cherry-pick only, the selected commit panel offers
**Cherry-pick only: preserve initially empty commits (`--allow-empty`)**.
Turning it on passes `--allow-empty` to Git when starting the pick. It does not
force a commit that becomes empty due to conflict resolution; for that case Git
still expects Skip or a manual `--allow-empty` commit. Merge, Rebase, and
Revert do not expose this option here: Merge Continue already handles a
resolved tree equal to HEAD, and Rebase has separate `--empty` modes. Merge
commits cannot be cherry-picked or reverted here because they
require choosing a mainline parent.

Selecting a conflicted file switches the panel to **CONFLICT**, with two
read-only views. **Stages** (the default) shows the base, ours, and theirs index
stages read from Git, including labels for missing stages and binary content
that is not displayed as text. **Combined diff** shows Git's `git diff --cc`
hunks with their original parent-column prefixes; binary conflicts and
unmerged paths that produce no combined diff are labeled. Switching views is
local and does not run Git. For conflicts that have an ours or theirs stage,
**Take ours** / **Take theirs** copies that index stage into the working-tree
file after an inline confirmation; this discards any unresolved edits in the
file. The index stays unmerged, so Mark resolved is still required afterward.
Missing stages (for example modify/delete) do not offer a button, and the base
stage cannot be taken. If the working-tree copy still looks like it contains
conflict markers (`<<<<<<<`, `=======`, `>>>>>>>`, or `|||||||`), an amber
warning reminds you to edit the file before marking it resolved. The warning is
advisory only and never blocks the button.

For text conflicts that do not contain binary or non-UTF-8 worktree content,
**CONFLICT EDITOR** loads the working-tree file into the in-app text editor.
Typing changes only a draft. **Save changes** asks for inline confirmation and
then replaces that worktree file; the index stays unmerged, so **Mark
resolved** is still required afterward. **Discard draft** restores the last
loaded or saved worktree text. While a draft is unsaved, Refresh, opening
another repository, switching files or diff sides, Take ours/theirs, Abort,
and other repository writes are blocked until the draft is saved or discarded.
The save also verifies that the worktree content still matches the text the
editor loaded. If another tool changed it, the save is rejected as stale, the
view refreshes, and the draft is kept for an explicit retry. A missing
working-tree copy opens an empty editor and saving recreates the file; binary
and non-UTF-8 worktree copies do not open the text editor.

The path, branch-name, commit-message, and conflict fields support cursor
movement, Backspace/Delete, Home/End, Unicode input, clipboard paste, and the
GPUI platform input/IME bridge. Text selection and drag-and-drop are not
implemented yet.

Staging supports whole-file actions and hunk- and changed-line actions for
modified text files. A whole-file **Stage** still replaces any previous partial
staged state for that file with its current worktree contents, while **Stage
hunk** applies only that hunk to the index without discarding other staged
hunks, and **Stage selected hunks** applies the checked hunks together in file
order. **Unstage hunk** / **Unstage selected hunks** reverse-apply only those
hunks. **Stage selected lines** / **Unstage selected lines** recalculate hunk
counts and apply or reverse only the checked additions and deletions in one
patch, leaving other staged and unstaged changes in place. Hunk and line
actions on added/deleted/renamed, binary, untracked, or conflicted entries are
not implemented yet; untracked file previews are also absent. A line selection
that would change an unselected no-final-newline boundary is refused instead
of rewriting that boundary. Conflict editing is limited to
whole-file text editing in the in-app editor; it does not cover binary or
non-UTF-8 worktree content. Take ours/theirs and conflict editor saves update
only the worktree; neither stages the result. Discard of staged-only changes,
renamed/copied entries, and conflicted files is not supported.

Branch writes currently cover local branches only. Branch rename, creation from
an arbitrary commit/tag, forced deletion, and remote/tracking-branch checkout
are not implemented. A checkout that cannot safely carry uncommitted changes
is rejected by Git and reported in the UI.

The app starts a normal local merge (fast-forward or a clean merge commit),
rebase of the current branch onto a local branch, Cherry-pick of one commit or
a contiguous non-merge first-parent range, and single-commit Revert. It does
not implement no-commit merge, arbitrary Cherry-pick OID lists, ranges
across merge commits, multi-commit Revert ranges, a mainline-parent choice for
merge commits, or arbitrary rebase/revert targets. Continue, Skip (for rebase,
cherry-pick, and revert), Quit, and Abort are available when Git has paused one
of the four operations.
The app starts both ordinary non-interactive rebases and interactive plans from
the in-app todo editor (Pick, Reword, Edit, Squash, Fixup, Drop and Up/Down
reordering). The todo editor does not expose `break`, `exec`, `label`, `reset`,
a generic in-app file editor or amend action for non-conflict files at an
`edit` stop, merge commits/non-linear pending histories, or more than 50
commits; use Git CLI or your own editor for those changes. Ordinary rebase
targets remain local branches only.
Reword messages are edited in the banner; `Apply message & continue` uses
`--amend --only` so it changes the message without absorbing staged content
or changing the author. Squash messages use `git commit --amend --file -`
without `--only`, absorbing the staged squash result into the previous commit
while preserving that commit's author; `--cleanup=strip` removes `#` comment
lines from Git's prepared combined message. It does not expose
`--keep-redundant-commits`.
`--allow-empty` is exposed only at
Cherry-pick start and only preserves commits that were already empty. `Mark
resolved` only stages the current worktree content; it never
blocks on conflict-marker content and the marker warning is a heuristic, not a
validation. The in-app conflict editor saves whole text files only and does not
stage the result. The combined diff is read-only, and Take ours/theirs only
copies one existing index stage into the worktree.

## Testing

```powershell
cargo test --workspace
```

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
  and each action badge cycles through Pick, Reword, Edit, Squash, Fixup, Drop
  and back. Verify a leading Fixup is rejected locally without running Git, Up/Down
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
- Real-repository rebase-todo tests verify pending-plan order and OID-list
  validation (empty, missing, duplicate, leading Fixup/Squash, merge history),
  reorder plus Drop, Fixup folding, the Reword/Edit/Reword pause chain,
  separated and consecutive Squash groups (including custom messages,
  author/tree preservation, grouped pause behavior), a Squash conflict resolved
  through Mark resolved into the message pause, and selected
  `--empty=keep|stop` behavior through the interactive plan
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

CI runs the same `cargo test --workspace` command on Windows and macOS. GPUI's
`test-support` dependency requires `proptest 1.12.0`; if a Cargo mirror has a
stale index and cannot resolve it, temporarily fetch from crates.io or update
the mirror. A visible-desktop (non-headless) manual smoke and real IME
composition are still separate follow-ups.

## Architecture

- `crates/domain` — pure domain models and validation (`RepositoryKey`, `GitPath`, branch, commit, diff, and status models)
- `crates/application` — `RepositoryService`, `RepositoryCoordinator`, write preconditions/optimistic revision validation, and the `GitEngine` port
- `crates/contracts` — serializable view models and `CommandError` boundary types
- `crates/infra` — system Git CLI adapter, parsers, and real-repository integration tests
- `apps/desktop` — the GPUI native application: all layout, event handling, focus, and text editing
- `docs` — architecture decisions, migration plan, roadmap, parity matrix, and implementation progress

The GPUI event handlers validate local input, run Git use cases on a Tokio
worker runtime, and update only the UI thread through GPUI entity updates.
`RepositoryView.revision` remains the optimistic concurrency token. A failed
write is never retried: the UI reads the real repository state from Git, shows
the error, and leaves the next action to the user.

## Contracts

`ghd-contracts` contains Rust view models and serde camelCase wire shapes used by
the application boundary and tests. There are no generated TypeScript bindings
or JavaScript build outputs after the GPUI migration.
