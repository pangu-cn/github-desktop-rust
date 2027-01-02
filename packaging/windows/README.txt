Desktop Rust @VERSION@ - Windows x86_64 portable preview
===========================================================

This archive is a portable preview build. It contains ghd-desktop.exe, LICENSE,
and this README. It is not signed with an Authenticode certificate.

Requirements
------------
- 64-bit Windows (x86_64).
- Git for Windows installed, with `git` available on PATH. Desktop Rust uses
  the Git command-line tools for repository operations.

Run
---
1. Extract the whole archive to a folder you can write to.
2. Run ghd-desktop.exe and open a repository from the app.
3. Optionally pass a repository path as the first command-line argument:
   ghd-desktop.exe C:\path\to\repository

This preview shows a console window in addition to the app window. It is a
side effect of the current executable being built as a console-subsystem
program.

Your data
---------
The recent-repository list, aliases, preferences, and language choice are kept
in a SQLite registry, normally at:

  %LOCALAPPDATA%\Desktop Rust\registry.sqlite3

Repositories themselves are not copied or modified by extracting this archive.
Back up the registry before removing it. Deleting it resets the recent list and
saved preferences.

Current limitations
-------------------
- This build has no code signature. Windows SmartScreen may warn when it is
  downloaded. Only run a build obtained through a channel you trust, and check
  its SHA-256 against the checksum published next to the archive. A checksum
  file downloaded from the same place is an integrity check, not proof of who
  produced the archive.
- There is no installer, uninstaller, Start Menu shortcut, file association,
  single-instance guard, or automatic updater. Launching the executable twice
  opens separate app instances.
- The executable does not yet carry the Desktop Rust icon, Windows version
  resources, or a custom application manifest. The project icon asset exists
  in the source tree but is not embedded in this build.
- This preview does not yet include a third-party license notice file. The
  Desktop Rust LICENSE is included. Do not treat this archive as a
  distribution-ready compliance package.

Updating and removing
---------------------
Exit all Desktop Rust windows. Download and verify a newer archive, extract it
to a new folder, and launch the new executable. Removing the app means deleting
the extracted folder; delete the registry separately if you also want to reset
the saved data.

License
-------
Desktop Rust is distributed under the MIT License. See LICENSE.
