# Packaging spike

This directory contains the executable packaging spike described by
[ADR-0004](../docs/adr/0004-release-packaging.md). The Windows portable zip is
the only route exercised on a real host. The macOS `.app` skeleton and the
signing/notarization script are unvalidated; no Apple signing, notarization,
installer build, or automatic updater is implemented.

## Windows

From the repository root (Windows PowerShell 5.1 or PowerShell 7):

```powershell
# Optional: reuse an existing target directory. If omitted, CARGO_TARGET_DIR is
# honored, then <repo>\target is used. The target is never deleted by these scripts.
$env:CARGO_TARGET_DIR = 'F:\github\dove-home-team\github-desktop-rust\target'

powershell -NoProfile -ExecutionPolicy Bypass -File .\packaging\windows\package-release.ps1
```

Outputs default to `packaging\.artifacts\windows\` (gitignored):

- `Desktop-Rust-<version>-windows-x86_64.zip`
- the same name plus `.sha256`
- the staging directory with the same base name

`package-release.ps1` uses `build-release.ps1` (locked Cargo resolution unless
`-AllowLockUpdate` is passed to the build script), reads the version from
`[workspace.package].version`, refuses a mismatched `-Version`, verifies the PE
is x86_64, and runs `verify-release.ps1` before succeeding. Useful variants:

```powershell
.\packaging\windows\build-release.ps1 -TargetDir 'D:\cargo-target'
.\packaging\windows\package-release.ps1 -TargetDir 'D:\cargo-target' -SkipBuild
.\packaging\windows\package-release.ps1 -Version 0.1.0
.\packaging\windows\verify-release.ps1 -ZipPath .\packaging\.artifacts\windows\Desktop-Rust-0.1.0-windows-x86_64.zip
```

## macOS skeleton (unverified on macOS)

Run on macOS only for a real bundle (other hosts warn and only assemble layout):

```bash
cargo build --release --locked -p ghd-desktop
packaging/macos/bundle.sh \
  --binary target/release/ghd-desktop \
  --output dist/macos
```

This writes an **unsigned** `Desktop Rust.app` skeleton in
`dist/macos/Desktop Rust.app`. Check the architecture with `lipo -archs`; the
script wraps the binary it is given and does not build a universal binary.
`packaging/macos/sign-and-notarize.sh` is an unvalidated skeleton for a later
Developer ID + notarytool + stapler flow; it is not wired into CI. Read its
header and ADR-0004 before trying it.

## Icons

```bash
python packaging/icons/generate-icons.py
```

Uses only the Python standard library and rewrites `desktop-rust.ico`,
`desktop-rust.icns`, and `desktop-rust.png` next to the script. The `.icns` is
copied into the macOS bundle skeleton. The `.ico` is **not** embedded in the
Windows executable and is not shipped in the Windows zip yet; embedding it
requires a build/resource change listed in the ADR.

## CI

`.github/workflows/release.yml` is manual-only (`workflow_dispatch`). Its
Windows job packages and uploads the portable zip; its macOS job is opt-in,
labelled unverified, and builds only an unsigned host-architecture skeleton. It
does not create a GitHub Release and does not change `rust.yml`.
