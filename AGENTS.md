# AGENTS.md

Entry point for coding agents working in this repository.

Read these first:

- [README.md](README.md) — product overview, feature summary, and quick start
- [docs/user-guide.md](docs/user-guide.md) — detailed user-facing behavior, keyboard shortcuts, and limitations
- [DEVELOPMENT.md](DEVELOPMENT.md) — verification commands, manual QA checklist, architecture, and internal contracts
- [status checklist](docs/status-checklist.md) — current feature checklist
- [implementation progress](docs/implementation-progress.md) — completed slices, evidence, known gaps, and next steps

Repository conventions for agents:

- Keep the sponsorship block at the very top of README.md intact; do not move it
  below project content or remove/reformat it when editing documentation.
- Keep documentation roles separate: product overview and quick start in
  README.md; detailed user behavior and limitations in docs/user-guide.md;
  build, verification, manual QA, architecture, and contract details in
  DEVELOPMENT.md; feature checklist in docs/status-checklist.md; detailed
  evidence and known gaps in docs/implementation-progress.md. Link instead of
  duplicating.
- After code changes, run the verification commands in DEVELOPMENT.md (format,
  clippy, tests, and desktop build) and update the status checklist,
  implementation-progress, ADR, and README when facts change.
- Record only verification actually performed; do not claim real-desktop, IME,
  or screen-reader validation without running it.
