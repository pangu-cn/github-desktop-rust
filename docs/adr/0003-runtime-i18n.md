# ADR-0003: Runtime i18n with per-locale JSON message catalogs

- Status: Accepted
- Date: 2027-01-02

## Context

The GPUI desktop UI was authored with English literals directly in `main.rs`.
Users need to switch the interface language at runtime, keep that choice across
restarts, and add more languages without touching every call site again.
Existing GPUI tests and the default product copy are English, so introducing
i18n must not change the default rendered strings.

## Decision

- `apps/desktop/src/i18n.rs` owns a `Locale` enum (`En`, `ZhCn`, `Ja`, `Ko`) and
  a thread-local current locale. `t(key)` translates in the current locale;
  `tf(key, args)` also replaces `{name}` placeholders. Explicit-locale
  `t_for`/`tf_for` variants keep unit tests deterministic.
- Catalogs are flat JSON objects in `apps/desktop/locales/{tag}.json` (for
  example `zh-CN.json`), embedded with `include_str!`. Keys are semantic
  (`topbar.open_repository`, `diff.clear_selection`, `switcher.item`) rather
  than source text. English is the fallback; a key missing everywhere renders
  the key so the gap is visible instead of panicking or showing an empty label.
- A test asserts that every locale has exactly the English key set, non-empty
  values, and identical placeholder sets per key.
- The language switcher is a group of compact status-bar buttons labelled by
  each language's endonym (English, 简体中文, 日本語, 한국어). Buttons are normal
  tab stops with Button role and `aria_selected`; mouse, Tab and Enter/Space
  switch immediately. English catalog values match the pre-i18n literals so
  existing tests and the default UI remain byte-for-byte equivalent.
- On selection the app updates the thread-local locale immediately, writes the
  `ui.locale` preference through the existing SQLite registry, and redraws.
  Startup prefers `ui.locale`; otherwise `LC_ALL`/`LC_MESSAGES`/`LANG`/
  `LANGUAGE` are parsed, with English as the final fallback for unsupported or
  Traditional-Chinese platform locales. A preference-write failure keeps the
  session language and shows a `registry_unavailable` error.
- No third-party i18n crate is added: the catalog, fallback, interpolation and
  runtime switch are small enough to own directly.

## Scope and known limitations

- The first slice localized the top bar, repository switcher, welcome page,
  recent/registry-backup surfaces, branch sidebar, Changes/History headings,
  diff and commit panel chrome, shared button labels, and their accessible
  names/descriptions where the message is in the catalog.
- A follow-up slice on 2027-01-02 added 337 keys (477 per locale) for operation
  banners and pause explanations, confirmation strips, rebase todo guidance,
  conflict editing guidance, commit/branch/discard prompts and common disabled
  reasons; three single-instance busy messages added during the merge bring the
  catalogs to 480 keys per locale. English values mirror the pre-i18n literals.
- Registry/recent-repository/alias/backup errors and native dialogs, repository
  open/refresh errors, staging/discard status text, some branch/operation start
  status and commit-range help text, and parts of diff keyboard help/accessible
  names remain English (about 223 unique prose literals, 259 occurrences after
  the follow-up slice). zh-CN/ja/ko translations have not been reviewed by
  native speakers.
- Locale detection reads environment variables only; platform locale APIs are
  not wired yet. Default Windows profiles therefore start in English until a
  language is chosen. Only Simplified Chinese is offered for Chinese locales;
  Traditional Chinese (`zh-TW`/`zh-HK`/`zh-Hant`) deliberately falls back to
  English rather than showing Simplified text.
- No plural, gender, date, number, collation or right-to-left support yet.
- Adding a locale means adding a `Locale` variant, a JSON catalog, its loader
  arm, and keeping the key/placeholder test green. Adding a message means
  adding the key to every catalog.

## Consequences

- UI string changes are visible in one feature slice but not yet exhaustive;
  the boundary is recorded in `docs/implementation-progress.md` and the user
  guide.
- The thread-local locale is per UI thread; background Git workers never read
  UI text. Tests inherit English from the app helper and restore it after a
  language-specific test, so existing English assertions stay stable.
