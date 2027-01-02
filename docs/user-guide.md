# User guide

This guide covers the Desktop Rust user interface: repository basics, staging
and diff selection, branches and operations, conflict handling, keyboard
accessibility, and current limitations. For prerequisites and launch commands,
see [README](../README.md). For feature status see the
[status checklist](status-checklist.md); for implementation evidence and known
gaps see [implementation progress](implementation-progress.md).

## Repository basics

In the native window, enter the path of a local Git repository in the top bar
and select **Open** (or press Enter while the path field is focused). Select
**Browse…** to choose a repository folder in the native system chooser. A
selected folder fills the path field and starts opening; cancelling leaves the
current path unchanged. While the chooser is open, Open, Refresh, and Browse are
disabled. Beside the path field, the **REPOSITORY** button opens a dropdown of
previously opened repositories in most-recent-first order, showing each entry's
alias (when set) or folder name plus its path. Choosing an entry fills the
path field and opens that repository. Entries whose folder is missing show
**Folder not found** and report the unavailable-folder error when chosen.
**Escape** or clicking outside the dropdown closes it without changing the
current repository. The switcher is disabled while a folder chooser is open or
a repository operation is running. Select a branch to browse its history and select a changed file to
read its patch. Use
**Stage** / **Unstage** on a file, then enter a commit message and select
**Commit staged changes**; **Amend last commit** reuses the staged index (or
just rewrites the message when nothing is staged). **Discard** asks for inline
confirmation and discards only that file's unstaged changes: tracked files are
restored from the staged index (staged content is kept), while an untracked
file is permanently deleted.

The app stores a local repository registry and the last-repository preference.
On Windows the registry is `%LOCALAPPDATA%\Desktop Rust\registry.sqlite3`; on
macOS it is `~/Library/Application Support/Desktop Rust/registry.sqlite3`
(other systems use `$XDG_DATA_HOME/Desktop Rust/registry.sqlite3` or
`~/.local/share/Desktop Rust/registry.sqlite3`). A successful open registers
and touches that repository and saves its registry id in the
`ui.last_repository` preference. When you start the app without a
command-line path, it automatically opens the saved repository if the path
still exists; a command-line path takes precedence. If the registry database
is unavailable, the repository still opens, but a visible error explains that
saved repositories are unavailable. Two spellings that resolve to the same
existing folder (for example a Windows 8.3 short name, a symlink, or a
different Windows separator or case) reuse one saved entry, displayed with the
spelling saved first. When no repository is open, the welcome
page's **Recent repositories** section lists saved repositories in
most-recently-used order. Each row shows its alias (when set) or folder name
and full path. **Open** reopens a saved repository. A row whose folder is
missing or inaccessible is marked **Folder not found**, cannot be opened, and
stays listed until you select **Remove**. Removing the last-opened record also
clears the matching `ui.last_repository` preference. Each row also offers
**Rename** to edit its optional display alias inline. The editor starts with
the saved alias (empty if none). Press Enter or select **Save alias** to store
the trimmed value; leaving it empty clears the alias and shows the folder name
again. **Cancel alias** discards the draft. Focus returns to that row's
**Rename** action after Save or Cancel.

The welcome page's **REGISTRY BACKUPS** section offers **Back up registry…** and
**Restore backup…**. Back up opens a native save dialog and writes a SQLite
snapshot of repositories, aliases, and preferences; it contains no credentials.
Restore first opens a file chooser, then shows an inline confirmation naming the
chosen file. **Restore registry** replaces the saved repositories, aliases, and
preferences and refreshes the recent list; **Cancel** leaves the current
registry unchanged. Restore accepts current-schema snapshots only. Invalid,
missing-table, or newer-schema files are rejected without changing the live
registry.

## Single instance

Only one Desktop Rust process runs for a user's app-data directory. Starting
the app again while it is already open does not create a second window: the
second process sends a small local message to the running instance, exits, and
never opens the registry database or runs Git itself. With no command-line
argument, the existing window is brought forward and the current repository,
path, status, and error stay unchanged. With a repository path, the running
instance fills its path field with that path (relative paths are resolved
against the second launch's current directory) and opens it through the normal
Open flow, including the rebase-todo and unsaved-conflict-draft guards,
registry updates, and error banners. If a repository operation is still
running, the forwarded path is refused with a visible `repository_busy` error
that names the path and the current repository and path stay unchanged; the
request is not queued. After the app exits or crashes, the next launch detects
the stale instance endpoint and starts normally. The lock lives next to the
registry as `single-instance.lock` in the app-data directory and uses only a
loopback connection; it is per-user-profile, not a cross-user or remote
service.

## Language

The right side of the status bar offers **English**, **简体中文**, **日本語**, and
**한국어** buttons. The active language has the accent border and is reported as
selected; select another language with the mouse or with Tab and Enter/Space to
switch the interface immediately. The choice is stored as the `ui.locale`
preference in the local SQLite registry and restored at startup. If the saved
value is unknown or unsupported, the app falls back to English. Before a
language has been chosen, `LC_ALL`, `LC_MESSAGES`, `LANG`, and `LANGUAGE` are
consulted for a supported locale; a default Windows profile without those
variables starts in English.

The catalogs translate the top bar, welcome page and recent/registry-backup
surfaces, branch sidebar, Changes and History headings, diff and commit panel
labels, shared buttons, operation banners and pause explanations, confirmation
strips, the interactive rebase todo guide, conflict editing guidance, commit
panel prompts, branch-delete/discard confirmations, counts, and common disabled
reasons. Some English copy remains for now: registry/recent-repository/alias
and backup errors and native dialog prompts, repository open/refresh errors,
staging/discard selection and status text, some branch and operation start
status messages, commit-range help text, and parts of the diff keyboard help
and accessible names. Untranslated keys fall back to the English catalog, so a
missing translation never leaves a blank label.

## Staging and diff selection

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
Clicking one toggles that line, switches the bar to line mode
(**Stage selected lines (N)** or **Unstage selected lines (N)**), and makes it
the range anchor. Shift-clicking another changed line selects every
added/deleted line from the anchor to that line, inclusive, in diff order and
across hunks. Shift-click works in either direction and replaces the current
line selection; repeat it to move the far endpoint. With no anchor (for example
after **Clear selection**), Shift-click behaves like a normal click. Hunk and
line selection are mutually exclusive; selecting the other kind replaces the
current selection. Clicking a line or anywhere in the diff scroll area also
gives that area keyboard focus. While it is focused, **Up**/**Down** move to
the previous/next changed line and select only that line (clamped at the first
and last changed line); without an anchor, **Down** selects the first changed
line and **Up** the last. **Shift+Up**/**Shift+Down** extend or shrink the
inclusive range from the fixed anchor to the new active endpoint. **Ctrl+A**
(**Cmd+A** on macOS) selects every added/deleted line in the current diff side,
clears any hunk selection, places the anchor on the first changed line and the
active endpoint on the last, and scrolls the target line into view; keyboard
movement also scrolls its target into view. These diff-only bindings apply only
while the diff has focus, so they do not trigger from the path, branch-name,
commit-message, or other text inputs. A selected addition is staged without its adjacent
deletion, and a selected deletion is staged without its adjacent addition;
unselected changes remain in the index. Switching the file or diff side,
refreshing, clearing, choosing a hunk, or any write reload clears line
selection and the anchor. A line selection that would rewrite an unselected
no-final-newline boundary (for example adding a line after an unselected last
line without a newline) immediately shows a warning in the selection bar and
is blocked locally before any Git request; the service applies the same check.
Include the paired change on that boundary or the whole hunk instead.

## Keyboard focus and accessibility

**Tab** and **Shift+Tab** move focus through every currently rendered
actionable control in visual order and wrap at the ends. This includes the
**REPOSITORY** switcher button and its open menu rows, the repository path, Open/Refresh/Browse, the status-bar language buttons, branch controls and rows, visible rebase-todo
controls, file rows and their Stage/Unstage/Discard/Mark resolved actions,
history rows and Cherry-pick/Revert, diff side selectors, hunk controls, the
diff area, commit message, Amend, Commit, and visible confirmations. Text
inputs keep their caret and value when focus returns. Opening the switcher and
moving through its rows works with Tab and Enter; Escape or clicking outside
closes it without changing the open repository.

If a focused control disappears because its action completes or its confirmation is
cancelled, focus moves to a persistent top-bar action: **Refresh repository**
while a repository is open, otherwise **Open repository**. Recent-repository
removal uses the more specific handoff to the next row, or to **Open repository**
when the list becomes empty.

When a button, selectable row, toggle, radio, or mode tab is focused, **Enter**
or **Space** activates it through the same path as a mouse click. Disabled
controls can receive focus but do not act. Selectable rows report whether
they are selected; checkboxes, radios, and tabs expose toggled or selected
state. The diff is a labeled group whose description carries keyboard
instructions and the selected-line count; changed-line checkboxes report
`Added line: …`/`Removed line: …` and toggled state, and the active line is the
group's active descendant while the diff has focus. Text inputs expose
`TextInput`/`MultilineTextInput` roles and labels (repository path, new branch
name, commit message, conflict editor, shell command, and rebase message).
Hunk Select/Stage buttons and the hunk checkbox are Tab stops; changed-line
checkboxes are reached with the diff's Up/Down, Shift+Up/Down, or Ctrl/Cmd+A
keys instead of adding dozens of Tab stops. GPUI 0.3 does not expose a true
disabled accessibility state, so disabled controls are described as disabled
and ignore activation. Real screen-reader playback has not yet been verified.

## Branches

Local branches can be managed from the Branches panel. Enter a name under the
list and press Enter or **Create**: a new local branch is created at HEAD and
checked out. Select another local branch to reveal **Checkout** and **Delete**.
Deletion requires inline confirmation and uses Git safe-delete semantics; an
unmerged or checked-out branch is refused, never force-deleted. Remote branches
are read-only, branch creation requires a first commit, and names are validated
in the Rust application layer before Git runs.

## Merging and starting operations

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
Skip is not offered at the rebase `edit`, `reword`, `squash`, `fixup -c`, or `break` pauses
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

## Rebase and interactive todo

The rebase banner reports the pause reason, with conflicts taking precedence:

For an interactive plan, select a non-current local branch and choose
**Edit todo...** next to **Rebase onto**. The app reads the pending commits for
`target..HEAD` oldest-to-newest (1–50), lists each with an action badge, and
lets you cycle **Pick → Reword → Edit → Squash → Fixup → Fixup -c → Drop → Break → Exec** and move rows with
**Up**/**Down**. **Cancel** closes the editor without running Git. **Start
interactive rebase** validates the todo against a fresh linear commit list,
then runs `git rebase --interactive` with the ordered plan installed through
`GIT_SEQUENCE_EDITOR`; the selected Drop/Keep/Stop empty-commit mode and
`--reapply-cherry-picks` are applied too. Each **Reword** pauses for the message
editor with Git's prepared message, and each **Squash** pauses for the combined
message (consecutive `squash` instructions are grouped by Git into one message
pause). **Edit** leaves a normal edit pause; conflicts and other stops use the
operation banner. The plan editor rejects merge or non-linear pending histories,
more than 50 commits, missing or duplicated commit ids, and a **Fixup**, **Fixup -c**, or **Squash** without a preceding kept commit. Each **Fixup -c** folds the
commit into the previous one like Fixup but pauses for a message editor seeded
from this commit's message, with the previous commit's message commented out
and the previous commit's author preserved. A plan with every commit set to
**Drop** moves the branch to the target. **Break** always replays its commit
normally and then inserts a standalone `break`, so Git pauses after that commit
before the next instruction; if it is on the last commit, Continue finalizes
the branch. A standalone break before the first commit is not exposed.
**Exec** also replays its commit normally, then inserts a standalone
`exec <command>` using the single-line shell command entered in that row. The
command runs with your user permissions through Git's shell (Git Bash's shell
on Windows, not PowerShell) only when you start the rebase, is not sandboxed,
and must be non-empty with no newline, carriage return, or NUL; a command
carried by any other action is rejected. Reordering rows keeps each Exec
command with its commit.

- **Conflict**: resolve conflicted files, **Mark resolved**, then Continue.
  Continue stays disabled while any conflict remains.
- **Paused for edit**: an interactive `edit` step already applied the commit at
  HEAD. Review or edit files with your own editor, stage any changes, then
  Continue (Git amends the edited commit); Abort returns to the pre-rebase
  branch.
- **Paused at break**: either an external `break` or the in-app **Break**
  action, which picks the selected commit and then inserts a standalone
  `break`. Inspect the repository, then Continue to resume; a break on the last
  commit finalizes the branch on Continue. Skip is hidden because Git's
  `--skip` acts like Continue at a break.
- **Exec command failed**: a replayed commit's `exec` command failed. The
  **Exec command failed** chip and banner show the command; earlier commits
  have been applied, and the next todo instruction has not run. Fix the cause,
  then Continue to resume at the next instruction; Git does not rerun the
  failed command on Continue. Skip is hidden at an exec failure stop; Abort
  restores the pre-rebase branch.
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
- **Paused for fixup message**: a `fixup -c` step has staged the fixup's changes
  before committing them. The in-app **FIXUP MESSAGE** editor starts with Git's
  prepared message, which uses this commit's message and comments out the
  previous commit's message; edit it and select **Apply message & continue** to
  fold the staged changes into the previous commit with that message (the
  previous commit's author is preserved) and resume. The draft survives a
  refresh of the same pause, and `#` comment lines are removed when applied.
  Skip is hidden; if the fixup commit conflicts, resolve it and **Mark
  resolved** to reach this message editor.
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

## Cherry-pick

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

## Conflicts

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

## Text editing and accessibility

The repository path, branch name, commit message, conflict editor, shell
command, and rebase message all use the shared GPUI editor. Multi-line editors
support Shift+Left/Right/Up/Down/Home/End and Shift-click selection, Up/Down
movement that remembers the preferred column, per-line Home/End, Ctrl/Cmd+A,
mouse click and drag selection within the editor, copy/cut, selection-aware
paste, undo/redo (Ctrl/Cmd+Z, Ctrl/Cmd+Shift+Z; Ctrl+Y also redoes on Windows),
and the platform input/IME bridge. In multi-line editors, moving the caret or
inserting text scrolls the field by the minimum amount needed to keep the
caret's line visible. Path and branch-name fields are single-line and flatten
line breaks. Undo history is per editor, capped at 256 edits, and resets when
the app replaces the value outside the editor.

During an active IME composition, the marked composing text is underlined;
the underline covers only the marked range.

Double-click selects the Unicode word segment at the pointer; a language
dictionary is not used for segmentation. Triple-click selects the whole line
including its line terminator. Ctrl/Cmd+Home and Ctrl/Cmd+End move the caret to
the start or end of the document; hold Shift to extend the selection to that
boundary.

A mouse drag stops when the pointer leaves the editor. File drag-and-drop is
not implemented. See
[Keyboard focus and accessibility](#keyboard-focus-and-accessibility) for the
app-wide Tab and Enter/Space behavior; real IME composition and screen-reader
playback remain unverified.

## Current limitations

Staging supports whole-file actions and hunk- and changed-line actions for
modified text files. A whole-file **Stage** still replaces any previous partial
staged state for that file with its current worktree contents, while **Stage
hunk** applies only that hunk to the index without discarding other staged
hunks, and **Stage selected hunks** applies the checked hunks together in file
order. **Unstage hunk** / **Unstage selected hunks** reverse-apply only those
hunks. **Stage selected lines** / **Unstage selected lines** recalculate hunk
counts and apply or reverse only the checked additions and deletions in one
patch, leaving other staged and unstaged changes in place. A normal line click
toggles that line and sets the range anchor; Shift-click selects the inclusive
range of changed lines from the anchor to the clicked line in either direction,
across hunks, replacing the current line selection. Hunk and line
actions on added/deleted/renamed, binary, untracked, or conflicted entries are
not implemented yet; untracked file previews are also absent. A line selection
that would change an unselected no-final-newline boundary shows a warning in
the selection bar and is blocked before a request; the service also refuses it
instead of rewriting that boundary. Conflict editing is limited to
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
the in-app todo editor (Pick, Reword, Edit, Squash, Fixup, Fixup -c, Drop, Break,
Exec and Up/Down reordering). Break is always a pick followed by a standalone break; it
cannot be inserted before the first commit as a standalone action. The todo
editor does not expose `label`, `reset`, a generic in-app file editor
or amend action for non-conflict files at an `edit` stop, merge commits or
non-linear pending histories, or more than 50 commits; use Git CLI or your own
editor for those changes. Ordinary rebase targets remain local branches only.
Exec runs the single-line command through Git's shell with your user
permissions and does not sandbox or capture its output; commands are executed
only after you start the plan.
Reword messages are edited in the banner; `Apply message & continue` uses
`--amend --only` so it changes the message without absorbing staged content
or changing the author. Squash messages use `git commit --amend --file -`
without `--only`, absorbing the staged squash result into the previous commit
while preserving that commit's author; `--cleanup=strip` removes `#` comment
lines from Git's prepared combined message. **Fixup -c** uses the same amend
command for its staged result, with Git's prepared message seeded from the
fixup commit instead. It does not expose
`--keep-redundant-commits`.
`--allow-empty` is exposed only at
Cherry-pick start and only preserves commits that were already empty. `Mark
resolved` only stages the current worktree content; it never
blocks on conflict-marker content and the marker warning is a heuristic, not a
validation. The in-app conflict editor saves whole text files only and does not
stage the result. The combined diff is read-only, and Take ours/theirs only
copies one existing index stage into the worktree.

Remote fetch, fast-forward-only pull, and push exist only in the library/adapter
layer and are not exposed in the desktop UI yet. They have been tested only
against local bare repositories (not a real SSH or HTTPS remote), do not report
progress or offer explicit cancellation/timeouts, and SSH support currently
consists only of read-only discovery of public-key files; no key generation,
ssh-agent handling, or GitHub registration is implemented. See
[ADR-0005](adr/0005-ssh-remote-foundation.md).
