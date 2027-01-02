# ADR-0006: Single-instance coordination through an app-data lock and loopback endpoint

- Status: Accepted
- Date: 2027-01-02

## Context

Desktop Rust had no single-instance coordination: each process opened its own
window and registry connection, and a repository path passed on the command
line only affected the process that received it. Opening two windows on the
same local repository risks two writers racing outside the in-process
`RepositoryCoordinator` serialisation, and makes the "open this repository"
command line experience surprising when an instance is already running.

The app is a native GPUI desktop binary and should not gain a platform-specific
scripting dependency or a network service for this. The coordination must work
with the existing app-data directory (`%LOCALAPPDATA%\Desktop Rust` on Windows,
`~/Library/Application Support/Desktop Rust` on macOS, XDG data home elsewhere)
and must not modify `RepositoryService` or its `expected_revision` semantics.

## Decision

`apps/desktop/src/single_instance.rs` implements the coordination with the
standard library and the `serde_json` dependency the desktop crate already
uses; there are no GUI imports and no new crates.

- The first process binds a loopback TCP listener on `127.0.0.1:0` (ephemeral
  port, never a fixed port), then atomically creates
  `<app-data>\single-instance.lock` with `create_new(true)` and writes the port
  plus a process-unique token. The file gets `0600` permissions on Unix.
- A later process reads that lock, sends one newline-delimited JSON message
  `{ "token": ..., "path": <string or null> }` to the loopback endpoint, waits
  for the `ok` reply, and exits with status 0 **before** opening the SQLite
  registry, creating a window, or running Git. Relative CLI paths are resolved
  against the second process's current directory with `std::path::absolute`.
- The listener thread only authenticates and queues messages. A UI-thread task
  started from `DesktopApp` polls the queue (120 ms timer), and for each
  message calls the stored `AnyWindowHandle` update to call
  `Window::activate_window()`, then applies the optional path by setting the
  path field and invoking the existing `open_repository` flow. The UI thread
  therefore keeps all window, registry, and Git-state transitions.
- A message without a path is focus-only: the path field, repository view,
  error, and status stay untouched. A message with a path that arrives while a
  repository operation is running (`working`) is refused with a visible
  `repository_busy` error and recovery guidance; the path field and current
  repository stay unchanged. Requests are never queued for later and the
  receiving process never writes Git state directly from the listener.
- Stale-lock recovery requires positive evidence that the owner is gone: a
  refused connection, or a lock that is unreadable after retries, or an
  endpoint that rejects the token. Removal compares the file contents with
  what was observed, so a new primary's lock is not deleted. Transient I/O
  errors leave the lock in place. `create_new` makes the initial acquisition
  atomic, and `Drop` stops and joins the accept thread, then removes the lock
  only if it still contains this instance's own contents.
- If the coordination setup itself fails, `main` prints a warning to stderr and
  starts the UI without single-instance protection rather than refusing to
  launch. If the endpoint remains unreachable after bounded retries, the same
  best-effort fallback applies.

## Alternatives considered

- **Named mutexes / named pipes / Unix domain sockets:** each needs
  platform-specific code and dependency review, and would not share one test
  path. Loopback TCP + files is portable across Windows, macOS, and Linux with
  no new dependency.
- **File lock only:** prevents a second process but cannot forward a repository
  argument or raise the existing window.
- **A small HTTP server or bundled helper:** unnecessary attack surface and
  distribution weight for a one-message desktop handshake.

A platform-native implementation could replace the transport later behind the
same `Startup` / `PrimaryInstance` boundary.

## Consequences and limits

- Scope is one app-data directory; launching with a different
  `LOCALAPPDATA`/`HOME`/XDG data directory is an independent profile and may run
  concurrently.
- The token lives in the per-user app-data lock file and guards against stale
  or mismatched endpoints, not against a malicious process running as the same
  user. The endpoint is loopback-only and the message can only ask the UI to
  open a local repository path under the user's own privileges. It accepts no
  code, Git command, or shell text.
- A second launch waits up to about 120 ms for the poll tick before its request
  is applied; path requests during a running operation are rejected rather
  than queued.
- There is no tray icon, hidden window, or notification. The window raise is
  only "bring the existing window forward"; whether a minimised window is
  restored depends on GPUI's platform `activate_window` implementation and is
  not separately verified.
- Verified on Windows by unit and GPUI tests and by a disposable real
  two-process smoke run (lock published, focus-only secondary exited 0 with the
  lock unchanged, path secondary exited 0 and the primary persisted the
  repository and `ui.last_repository`). The real smoke did not visually assert
  foreground focus or minimise/restore; macOS/Linux process-level checks remain
  manual follow-up.
