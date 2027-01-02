# ADR-0004: Release packaging, signing, and update strategy

- Status: Proposed (packaging spike implemented and locally exercised on Windows)
- Date: 2027-01-02
- Branch: `spike/release-packaging`, based on `d0a23e7`
- Scope: packaging of the existing `ghd-desktop` binary. This ADR does not change
  application behavior, the Rust dependency graph, or the existing `rust.yml`
  required checks.

## Decision summary

1. The first artifact is an **unsigned Windows x86_64 portable ZIP**: the release
   executable, `LICENSE`, a short end-user `README.txt`, and a SHA-256 sidecar.
   It is a preview artifact, not an approved public/production release.
2. Do not add an installer or an updater to the first release. A secure update
   path requires signing identities, a signed update manifest, atomic
   replacement, and rollback handling that do not exist yet.
3. If the project supports a Windows installer after the portable preview, the preferred
   next step is a per-user **NSIS** installer. **MSIX** is a separate
   distribution/identity workstream; **WiX/MSI** is the preferred option only
   when enterprise silent deployment becomes a requirement.
4. Ship a macOS `.app` skeleton now for review and CI iteration, but keep it
   **experimental and unsigned** until it has been built and tested on macOS and
   signed/notarized with a Developer ID. No macOS execution, signing, or
   notarization is claimed by this spike.

## 1. Current state at this worktree's base

The following was verified in this worktree at `d0a23e7` unless noted as a
post-change measurement.

Integration note: after this spike branched, `main` gained single-instance
coordination ([ADR-0006](0006-single-instance.md)) and this spike was merged on
top of `d0a23e7`. The packaging scripts were not re-run against the merged
tree; section 1 describes the base commit as stated.

- The single desktop target is the GPUI 0.3 application `ghd-desktop` in
  `apps/desktop`. The root workspace lists it in `members`, but **not** in
  `default-members`. A bare `cargo build --release` at the root therefore does
  not build the app; packaging uses `cargo build --release -p ghd-desktop`
  explicitly.
- `apps/desktop/Cargo.toml` inherits the workspace version (`0.1.0`) and MIT
  license. There is no `build.rs`, no Windows resource script, no icon, no
  Windows version resource, and no custom application manifest. There are also
  no `[profile.release]` settings in the root manifest. The toolchain is pinned
  to Rust 1.100.1 by `rust-toolchain.toml`.
- The executable is currently built as a **console-subsystem** program:
  `apps/desktop/src/main.rs` has no `#![windows_subsystem = "windows"]` or
  equivalent attribute. The locally built executable reports PE subsystem 3
  (console), so a console window accompanies the app. Its Windows
  `FileVersionInfo` fields (FileDescription, ProductName, FileVersion,
  CompanyName, OriginalFilename, etc.) are all empty. This is a product-quality
  gap, not just cosmetic: file properties, Explorer/taskbar icon, version
  comparison, and crash diagnostics all depend on resources that are not there.
- The product name used in the window title and data path is `Desktop Rust`.
  The window title is set literal to `Desktop Rust` in `main.rs`. The registry
  path logic in `apps/desktop/src/main.rs` (around lines 10385-10408) uses
  `%LOCALAPPDATA%` (falling back to `%APPDATA%`) on Windows and
  `~/Library/Application Support` on macOS, then appends `Desktop Rust` and
  `registry.sqlite3`. A future installer or updater must not move or delete
  that user data. The Windows user README states the normal path.
- The app invokes the `git` command-line program, so Git for Windows must be
  installed and on `PATH` on Windows. This is a runtime prerequisite, not a
  bundled dependency.
- The registry migrations are forward-only. `Registry::open` applies pending
  migrations transactionally and rejects a database written by a newer build
  (`UnsupportedSchema`; see `crates/infra/src/registry.rs`, especially the
  schema notes and error definition). A naive rollback after a future schema
  bump could therefore leave the older app unable to open its own data.
- At this base there was no single-instance guard (single-instance coordination
  landed on main after this worktree branched; see
  [ADR-0006](0006-single-instance.md)), nor a native menu, installer,
  uninstaller, signing/notarization setup, update check, or update transport.
  Packaging must not assume any of these exist.
- `.github/workflows/rust.yml` runs format, clippy, workspace tests, and a debug
  desktop build on Windows and macOS. It is the required-check workflow and was
  not edited by this spike. No packaging existed before this change.

### What this spike adds

| Path | Purpose |
| --- | --- |
| `packaging/windows/build-release.ps1` | Locked release build with an explicit or `CARGO_TARGET_DIR`-derived target directory; restores caller environment afterwards. |
| `packaging/windows/package-release.ps1` | Resolves the Cargo version, builds unless `-SkipBuild`, stages `ghd-desktop.exe` + `LICENSE` + rendered `README.txt`, writes a zip with sorted entries and fixed timestamps, and emits a `.sha256` sidecar. |
| `packaging/windows/verify-release.ps1` | Verifies the sidecar, archive paths/required entries, extracts to a temporary directory, checks the PE machine, compares `LICENSE` to the repository copy, and checks the README placeholder was rendered. |
| `packaging/windows/README.txt` | End-user portable preview instructions and current limitations (version placeholder is filled at staging time). |
| `packaging/macos/bundle.sh` | Builds the unsigned `Desktop Rust.app` skeleton from a supplied executable; checks Mach-O/`lipo` only on macOS. |
| `packaging/macos/sign-and-notarize.sh` | Clearly marked **unvalidated** Developer ID/hardened-runtime/notarytool/stapler skeleton; not wired into CI. |
| `packaging/icons/generate-icons.py` and generated `.ico`, `.icns`, `.png` | Standard-library-only icon generator and its committed outputs. Only the `.icns` is wired into the macOS skeleton; the `.ico` is not embedded in the Windows executable. |
| `.github/workflows/release.yml` | Manual `workflow_dispatch` Windows packaging/upload job, plus an opt-in, explicitly unverified macOS skeleton job. Does not publish a GitHub Release. |
| `packaging/README.md` | Short operator entry point; this ADR remains the decision/evidence record. |

No production Rust source, Cargo manifest/dependency, shared product document,
or existing workflow was modified by this slice.

## 2. Windows packaging options

None of MSIX, NSIS, WiX, `rcedit`, or `signtool` was installed on the test
machine, so the installer comparisons below are design analysis, not executed
results. The portable ZIP path is the only Windows route exercised here.

| Option | Identity and update implications | Strengths | Costs and risks | Recommendation |
| --- | --- | --- | --- | --- |
| **Portable ZIP** | No package identity. Updates are a manual download/replace. No install/uninstall registration. | Smallest moving part; works from a user-chosen folder; full-trust filesystem access for arbitrary repositories; no signing certificate needed to *build* it. | Unsigned warning/SmartScreen; console window and missing resources until fixed; no shortcuts, associations, uninstall entry, or update. Users must keep the folder writable. | **First release.** Treat as an unsigned preview until the gaps in section 2.1 are closed. |
| **MSIX** | Requires a package identity (name, publisher, publisher display name, four-part version, architecture) and a signed package whose publisher matches the signing certificate. App Installer can provide managed updates when configured with an update endpoint. | Modern install/update story, clean uninstall, Store distribution possible; OS-managed update checks. | Identity must be chosen and kept stable; certificate and Store/sideload decisions; app manifest and image assets; `runFullTrust` desktop packaging is needed for this app's kind of file/Git access, and package identity plus some filesystem/registry virtualization must be tested with the Git CLI, arbitrary repositories, and `%LOCALAPPDATA%`. Not locally tried. | Later, as its own workstream if Store or App Installer-managed updates are wanted. Not the first route. |
| **NSIS** | No package identity. Code signing is recommended/needed for trust but is independent of the installer format. No built-in secure auto-update service; updater plugins/custom helpers would be additional work. | Mature scriptable installer; per-user install without elevation is straightforward; Start Menu shortcuts, uninstaller, file associations, and custom checks are conventional; retains a full-trust process model. | Script maintenance; silent/enterprise deployment and upgrade policy are custom; installer and every binary still need signing. Not installed/tested here. | **Preferred first installer after the portable preview**, targeting per-user installation without admin. |
| **WiX / MSI** | Windows Installer package, typically per-machine; major-upgrade rules and signing apply. No built-in internet auto-update (custom updater or a bundle/update service is required). | Strong enterprise deployment/silent-install story, repair/uninstall, Group Policy familiarity. | More authoring ceremony and machine-wide permissions; component/upgrade rules; UX for per-user installs is less direct; not installed/tested here. | Only when managed/enterprise deployment is an explicit requirement. |

Recommendation detail: after the ZIP preview, an NSIS per-user installer is the
lowest-risk way to add shortcuts, an uninstall entry, and a stable installation
directory without taking on MSIX package identity. MSIX should not be treated as
"just another zip": it changes identity, signing, installation, and update
semantics and needs a clean-machine test matrix.

### 2.1 Windows executable resources and metadata still required

These are release-hardening prerequisites; they are **not done** in this spike.

- **Icon.** A multi-resolution `packaging/icons/desktop-rust.ico` exists and can
  be loaded by .NET's `System.Drawing.Icon` (32x32 default frame). It is not in
  the executable's resources and is not in the Windows ZIP. Embedding requires
  a Windows resource (an icon group plus individual icon frames) compiled into
  the `.exe`. The clean route is an `apps/desktop/build.rs` plus a Windows
  resource build-dependency such as `winresource`/`embed-resource` (and an `.rc`
  or equivalent generated input). That changes the Cargo build graph and was
  out of scope here. A post-link tool such as `rcedit` is an alternative, but
  then the tool must be pinned/checksummed, and it must run **before**
  Authenticode signing. A runtime window/taskbar icon may additionally need
  application code (`WindowOptions`/window icon and an AppUserModelID strategy);
  packaging alone cannot provide that.
- **Version resource.** Add `VS_VERSIONINFO` data for at least `FileDescription`,
  `ProductName` ("Desktop Rust"), `CompanyName` (confirm the legal entity;
  `LICENSE` currently says `pangu-cn`), `LegalCopyright`, `OriginalFilename`
  (`ghd-desktop.exe`), `InternalName`, `FileVersion`, and `ProductVersion`.
  Derive numeric version fields from the workspace version (for `0.1.0`, a
  Windows form such as `0.1.0.0`). Prerelease SemVer must not be silently
  misrepresented; define the mapping when needed. Sign after the resource
  compiler has written the final bytes.
- **Application manifest.** Embed a manifest declaring at least
  `requestedExecutionLevel level="asInvoker"` (do not require elevation),
  Per-Monitor V2 DPI awareness, supported Windows versions, and optionally
  `longPathAware`. Confirm visual layout and accessibility under scaled
  displays after embedding. There is no manifest today; the app currently
  receives OS defaults/compatibility shims.
- **Subsystem and diagnostics.** Replace the observed console-subsystem build
  with a GUI-subsystem attribute for release (for example a release-gated
  `#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]` in
  `main.rs`). Because a GUI-subsystem failure is silent, add a log file/panic
  reporting path or a user-visible error strategy before hiding the console.
  This is an application-source change, not a packaging-only change.
- **Authenticode signing.** Use a code-signing certificate and SHA-256
  timestamping on the final `.exe`, then on the installer. Keep private keys in
  an HSM/CI signing service or an appropriately controlled account. No
  certificate, signing step, or signature verification exists here. Signing is
  orthogonal to the update-manifest signature discussed in section 4.
- **Third-party notices.** The ZIP contains the project's MIT `LICENSE` but no
  inventory of dependency licenses/NOTICE obligations. Generate and review a
  third-party notices file (for example with a license-inventory tool) once
  dependencies are frozen, and include it before treating an artifact as
  compliance-ready.
- **Distribution details.** No Windows minimum-version matrix has been tested
  beyond the host (Windows 10 build 19045). Do not infer supported Windows
  versions solely from `windows-latest`.

## 3. macOS `.app` bundle

### 3.1 Structure produced by `bundle.sh`

```text
Desktop Rust.app/
  Contents/
    Info.plist
    PkgInfo                       # APPL????
    MacOS/
      ghd-desktop                 # copied binary, mode 0755
    Resources/
      AppIcon.icns                # generated icon, copied here
      LICENSE
    _CodeSignature/CodeResources  # created only by codesign; absent now
```

`Info.plist` is generated with:

| Key | Value in this spike |
| --- | --- |
| `CFBundleIdentifier` | `io.github.pangu-cn.desktop-rust` (**provisional**) |
| `CFBundleName`, `CFBundleDisplayName` | `Desktop Rust` |
| `CFBundleExecutable` | `ghd-desktop` |
| `CFBundlePackageType` / `PkgInfo` | `APPL` / `APPL????` |
| `CFBundleShortVersionString` | `0.1.0` (from the Cargo workspace; an override must match) |
| `CFBundleVersion` | Numeric build form, `0.1.0` here (prerelease suffix stripped for this field) |
| `CFBundleIconFile` | `AppIcon` (points at `Resources/AppIcon.icns`) |
| `LSMinimumSystemVersion` | `12.0` (**proposed policy placeholder, not validated**) |
| `NSHighResolutionCapable`, `NSPrincipalClass` | `true`, `NSApplication` |
| `LSApplicationCategoryType` | `public.app-category.developer-tools` |

The default bundle identifier is a proposal derived from the repository owner;
it is not registered, confirmed as owned, or guaranteed to be final. Choose and
freeze it before Developer ID signing or any update scheme: changing it later
changes the app's identity for Launch Services, privacy/permission records, and
updaters. Signing does not make an unowned identifier legitimate.

`LSMinimumSystemVersion` 12.0 is only a value written into the skeleton. It is
not a tested support floor. The real floor must come from the Rust/GPUI
dependencies, an explicit deployment target used during compilation, and
testing on the oldest supported macOS. Do not advertise macOS 12 support until
that work is done.

### 3.2 Architectures

`bundle.sh` wraps exactly the executable it is given. The draft macOS CI job
builds only the runner's host architecture and does not claim a universal
binary. For a universal release:

1. build both `x86_64-apple-darwin` and `aarch64-apple-darwin` release binaries
   (with compatible deployment-target settings);
2. combine them with `lipo -create -output ghd-desktop <x86_64-binary> <arm64-binary>`;
3. confirm `lipo -archs` lists both architectures and test each architecture on
   real hardware (or a supported VM);
4. sign the universal result and run the `codesign`/Gatekeeper checks again.

This is not implemented or tested. Universal binaries must not be inferred from
the `.app` layout.

### 3.3 Signing, hardened runtime, notarization, and Gatekeeper

None of the following has been run by this spike. `sign-and-notarize.sh` is an
**unvalidated skeleton** documenting the intended sequence; it is not called by
the workflow and has only been exercised in `--dry-run` mode.

For direct (non-App-Store) distribution Apple's expected flow is:

1. Join the Apple Developer Program and obtain a **Developer ID Application**
   certificate with its private key. Ad-hoc signing (`codesign --sign -`) is only
   for local development and does not establish distributable trust.
2. Sign code inside-out with `codesign`, using `--options runtime` for hardened
   runtime and `--timestamp` for a secure timestamp. This bundle has one main
   executable today; future frameworks, dylibs, and helper executables must be
   signed before the outer bundle. Do not rely on `--deep` for signing.
   Entitlements should be minimal and justified; none are supplied here. If
   GPUI/wgpu needs any specific entitlement it must be discovered and tested,
   not added speculatively.
3. Verify with `codesign --verify --deep --strict --verbose=2` and inspect the
   signature with `codesign --display --verbose=4`.
4. Submit a ZIP of the signed app using `xcrun notarytool submit ... --wait`
   with a notarization credential/keychain profile. Notarization is Apple's
   malware scan; hardened runtime and notarization are separate requirements.
5. On acceptance, staple the ticket (`xcrun stapler staple`), validate it
   (`xcrun stapler validate`), and assess with
   `spctl --assess --type execute --verbose=4`. Re-create the distribution ZIP
   **after** stapling. A rejected submission must stop the release.
6. Test on clean Intel and Apple-silicon Macs. In particular, an unsigned app
   downloaded through a browser/quarantine path should be expected to be blocked
   by Gatekeeper; removing the quarantine attribute is a local development
   workaround, not a distribution solution.

`notarytool` needs credentials (App Store Connect API key, Apple ID with an
app-specific password, or a stored keychain profile). Those secrets, the
Developer ID certificate, and the CI signing steps are not present. No macOS
binaries, `codesign`, `spctl`, `notarytool`, or `stapler` were executed here.
The `.app` must be built, launched, signed, and notarized on a Mac before this
route can be called validated.

## 4. Automatic updates

### 4.1 Decision for this spike

**No automatic update in the first release, and no update code in this
spike.** The portable ZIP is updated by downloading, verifying, and extracting
a newer archive manually. The SHA-256 sidecar detects accidental corruption; it
is not a digital signature and does not prove who produced the file if the
distribution channel or sidecar is also replaced. Do not build an in-app
updater on top of that trust level.

### 4.2 Candidate approaches

| Candidate | Fit and mechanics | Main costs / risks | Assessment |
| --- | --- | --- | --- |
| **Owned self-update helper** | App checks a signed manifest, downloads a package, stages and verifies it, then a separate helper waits for app exit, swaps versioned directories, and relaunches. Works with portable ZIP layout. | Must design and audit download, signature verification, archive extraction, locks, permission handling, atomic activation, health checks, rollback, and platform-specific replacement. Running executables and `.app` bundles cannot simply be overwritten in place. | Keep as a future option after the installer/trust model. Requires a versioned installation layout rather than the current loose exe in a user-chosen folder. |
| **Installer/platform-managed updates** | MSIX with App Installer update settings; macOS Sparkle appcast updates for a signed `.app`; custom installer update / WinSparkle (Windows) or Sparkle (macOS) with a web feed. | Needs an installer/package identity or a signed app and native updater integration. Sparkle/WinSparkle are native components that would need Rust/FFI or helper integration from GPUI. MSIX cannot update this portable ZIP. | Preferred long-term direction on macOS (Sparkle) and a reason to choose MSIX only if its identity/update model is desired. Not evaluated in code. |
| **Third-party generic updater library/service** | Candidates to assess include the Rust `self_update` crate, TUF-based update metadata libraries, or an external updater binary/framework (Sparkle/WinSparkle). Tauri's updater is designed around a Tauri application and is not a drop-in for this GPUI app. | Dependency/maintenance and platform coverage; still requires an update signing key, stable install directory, release feed, and rollback/compatibility policy. No candidate was evaluated, imported, or tested in this spike. | Reassess after signatures and installer decisions; do not add an updater dependency speculatively. |

### 4.3 Trust and signature requirements for any future updater

- Serve update metadata and artifacts over HTTPS, but treat TLS as transport
  only. The update **manifest** must be signed with a dedicated offline key
  (for example Ed25519) whose public key is embedded in the app. A practical
  record contains channel, monotonic version, platform/architecture, minimum OS,
  artifact URL, byte length, SHA-256, optional minimum-version/security floor,
  key id, and expiry/rollout data. Verify the signature before trusting any
  field, and do not confuse the artifact hash with that signature.
- Download to a staging area and verify signed manifest + length + SHA-256
  before extraction or prompting for restart. On Windows also verify the
  Authenticode signer of the downloaded executable; on macOS verify the
  Developer ID signature and notarization/Gatekeeper requirements for the new
  bundle. Code-signing trust and update-authorization trust are complementary;
  neither replaces the other.
- Reject version downgrade/replay, expired metadata, wrong channel/architecture,
  and unexpected key ids. Publish a key-rotation plan and keep update-signing
  keys out of the repository and ordinary CI secrets. A signed "rollback to
  version X" instruction, if supported, needs its own security-floor policy.
- Signing of Windows binaries and macOS bundles does not exist yet, so these
  steps are prerequisites, not current capabilities.

### 4.4 Exit, replacement, and restart sequence (future)

1. Check on a bounded schedule (startup plus a low-frequency timer) and present
   the new version/changes; never download and replace silently before consent.
2. On acceptance, stop starting new Git operations, wait for running workers to
   finish or let the user cancel, save preferences and locale, close the
   registry and other handles, and close all windows. The current app has no
   single-instance guard, so the helper/launcher must prevent multiple
   instances or detect and refuse a busy installation. Integrate with the
   separate single-instance work when it lands.
3. Hand off to a helper that is not inside the code being replaced. It should
   re-check that the app has exited, verify the staged package again, make an
   atomic version-directory switch (Windows) or replace the whole bundle
   atomically (macOS), and relaunch through the normal launcher (`open`/Launch
   Services on macOS). Never partially overwrite files in a running install.
4. The relaunched app writes a health marker after startup and registry open
   succeed. If it crashes before that marker, the helper switches back to the
   kept previous version and reports the failure instead of retrying forever.
   Retain enough old-version disk state for one rollback and a user-visible
   error/log path.

### 4.5 Rollback and data compatibility

Rollback is not just keeping the previous executable. The app's registry uses
forward-only SQLite migrations and explicitly rejects newer schemas with
`UnsupportedSchema` (`crates/infra/src/registry.rs`). A newer build that bumps
`user_version` can leave an older build unable to open the database. Before any
update that may migrate data, take a registry backup, define schema
compatibility (expand/contract migrations) or restore the pre-update backup on
rollback, and accept that restoring loses changes made since the update.
User data stays in the per-user data directory; program files live in
versioned, replaceable directories. Test rollback across at least one version
pair and cover automation with a signed Windows and macOS test matrix.

## 5. Verified, not verified, and follow-up work

### 5.1 Actually executed in this spike

Environment: Windows 10 Home 10.0.19045, x86_64; Windows PowerShell 5.1
(`pwsh` was not installed); Cargo/rustc 1.100.1 with host
`x86_64-pc-windows-msvc`; Git Bash 5.2.26 for shell checks; Python 3.11.15;
actionlint 1.7.12. The shared target directory was
`F:\github\dove-home-team\github-desktop-rust\target` (about 21.8 GB before,
23.0 GB after); it was not deleted or cleaned. The workflow selects
`shell: powershell` (Windows PowerShell 5.1) for its Windows steps to match the
shell used for local validation; PowerShell 7 (`pwsh`) was not installed.

1. Ran `cargo build --release -p ghd-desktop --locked` from the worktree with
   `CARGO_TARGET_DIR` set to the shared target. It succeeded in 19m02s and
   produced `target/release/ghd-desktop.exe` (18,383,360 bytes, SHA-256
   `99d4445ba2f9cf8222ef048143e6b36f6490f18bd2864fbfe77c8f493ef916a1`).
   This is the same executable later extracted from the ZIP.
2. Ran `powershell.exe -NoProfile -ExecutionPolicy Bypass -File
   packaging/windows/package-release.ps1 -TargetDir <shared target>
   -Version 0.1.0`. It rebuilt incrementally in 5.83s, staged the three files,
   created and verified the archive. Result:
   `packaging/.artifacts/windows/Desktop-Rust-0.1.0-windows-x86_64.zip`,
   6,828,533 bytes, SHA-256
   `ac630ae07684da297dbfe3b22b7c97e859de274aeac59643caa36f2b6ce7e3f7`;
   sidecar `.zip.sha256` contains the same hash. The archive has exactly three
   files under `Desktop-Rust-0.1.0-windows-x86_64/`:
   `ghd-desktop.exe` (18,383,360 bytes), `LICENSE` (1,086), `README.txt`
   (2,543), all with fixed `2020-01-01T00:00:00` timestamps.
3. Set `CARGO_TARGET_DIR` in the environment and ran the package script with
   neither `-TargetDir` nor a build (to exercise environment sharing) a second
   time; it reused the external target, regenerated the same ZIP size and
   SHA-256, and verify-release re-checked checksum, top-level directory, PE
   machine `0x8664`, executable hash, LICENSE match, and README rendering.
4. Checked `[System.Diagnostics.FileVersionInfo]` on the built executable: all
   product/version fields listed in section 2.1 were empty. Read the PE header:
   machine `0x8664`, optional-header magic `0x020B` (PE32+), subsystem `3`
   (console).
5. Parsed all three PowerShell scripts with PowerShell's AST parser: zero parse
   errors. Ran `cargo fmt --all -- --check`: exit 0. `actionlint -color
   .github/workflows/release.yml`: exit 0; a separate PyYAML parse asserted both
   jobs/inputs and passed. The existing `rust.yml` was not touched.
6. Ran `python packaging/icons/generate-icons.py`: `desktop-rust.ico`
   (107,614 bytes), `desktop-rust.icns` (66,926), `desktop-rust.png` (11,504).
   The generator self-checks container headers/chunks; .NET loaded the ICO
   (32x32 default frame), and the PNG preview was inspected. The ICNS has not
   been loaded by macOS.
7. Ran `bash -n` on both macOS scripts (exit 0). Deliberately exercised
   `bundle.sh` on Windows with the Windows executable as a non-Mach-O
   placeholder: it correctly warned, skipped Mach-O/`lipo` checks, and produced
   the expected directory layout; Python `plistlib` loaded Info.plist with the
   expected keys, `PkgInfo` was `APPL????`, and files were in place. A version
   mismatch exited 1. Ran `sign-and-notarize.sh --dry-run` and captured the
   intended command sequence. These are **layout/syntax checks only**, not
   macOS validation; the smoke bundle was removed afterwards.

### 5.2 Not verified

- **macOS entirely:** the `.app` has never been built, launched, or inspected
  with `plutil`/`codesign` on macOS. No claim is made about GPUI launch,
  Gatekeeper, bundle identifier behavior, `NSPrincipalClass`, DPI/retina, or
  macOS 12 support. The `.icns` has not been rendered by Finder/Dock.
- **Apple signing and notarization:** no Developer ID certificate, hardened
  runtime signing, notary submission, stapling, Gatekeeper assessment, or
  universal binary was produced or tested. `sign-and-notarize.sh` is a
  non-production skeleton; treat it as a plan needing verification, not a
  working release process.
- **GitHub Actions:** neither `release.yml` nor a macOS job was executed on
  GitHub. Linting only proves syntax/known-expression checks in actionlint
  1.7.12; it does not verify runner availability, action versions, secrets, or
  network. The macOS job is opt-in and explicitly unverified. No GitHub Release,
  tag, or artifact publication beyond `upload-artifact` is configured.
- **Windows polish and trust:** no embedded icon, version resource, manifest,
  GUI-subsystem change, Authenticode signing, installer, file association,
  uninstaller, or third-party notice file. No SmartScreen/Download-from-web
  test. The packaged app was not launched in this spike; the evidence covers
  build/package structure/metadata and hashes, not a fresh-machine GUI smoke.
- **Update behavior:** no updater, update manifest, key, signature check,
  staging/swap helper, health check, rollback test, or data-migration
  compatibility test exists. All update content is design only.
- Windows releases on OS versions other than the Windows 10 19045 host, and
  ARM64 Windows, were not validated. The packaging script refuses a non-x86_64
  PE rather than mislabeling it.

### 5.3 Recommended follow-up split

1. **Windows release hardening (application/build change):** add resources,
   version info, manifest, GUI subsystem plus diagnostics, and a reviewed
   third-party notices file; then sign the final executable and test on a clean
   Windows VM. Revisit the ZIP README when those statements change.
2. **Mac validation and distribution (requires Apple account/macOS):** build on
   an actual macOS runner/clean Mac, verify the bundle, decide the deployment
   target and bundle ID, implement universal builds, then exercise Developer ID
   signing, hardened runtime, notarization, stapling, and Gatekeeper on clean
   Intel/Apple-silicon systems.
3. **Installer workstream:** NSIS per-user installer first if shortcuts and a
   stable install location are needed; consider WiX only for enterprise
   requirements and MSIX only with dedicated identity/signing/update ownership.
4. **Release automation:** after the above works manually, pin signing inputs,
   add a release job that creates a tagged GitHub Release only with explicit
   protected-environment approval, and verify the artifact/checksums from that
   run. Keep `rust.yml` required checks independent.
5. **Updater workstream:** write a threat model and signing-key ceremony first;
   choose Sparkle on macOS and either installer-integrated updates or a small
   verified helper on Windows; add versioned install layout, single-instance
   coordination, staged rollout, health checks, rollback, and schema
   compatibility tests before enabling any automatic update.
