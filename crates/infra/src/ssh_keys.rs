//! Read-only discovery of OpenSSH key candidates.
//!
//! This module never generates keys, never reads key file contents (public or
//! private), never talks to ssh-agent or the network, and never logs anything.
//! It only lists `*.pub` regular files in an SSH directory and records whether
//! the conventionally named sibling private-key path exists.
//!
//! Key generation, passphrase handling, `ssh-agent`, GitHub key registration,
//! and revocation are deliberately not implemented here; see ADR-0005.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// A candidate key pair discovered by filename. No file contents are read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SshKeyCandidate {
    /// `<ssh_dir>/<name>.pub`; the only file a future UI may display or offer
    /// to copy after an explicit user action.
    pub public_key_path: PathBuf,
    /// `<ssh_dir>/<name>`, the conventional OpenSSH private-key path. Only the
    /// path is recorded; its bytes are never read by this module.
    pub private_key_path: PathBuf,
    /// Whether the conventional private-key path exists as a file. This does
    /// not imply it is a valid key, has a passphrase, or has safe permissions.
    pub private_key_present: bool,
}

/// The conventional SSH directory for a home directory: `<home>/.ssh`.
pub fn ssh_directory(home: &Path) -> PathBuf {
    home.join(".ssh")
}

/// The conventional SSH directory for the current process user, from `HOME`
/// (Unix convention) or `USERPROFILE` (Windows). Returns `None` when neither is
/// set. The directory is never created by this function.
pub fn default_ssh_directory() -> Option<PathBuf> {
    let home = std::env::var_os("HOME")
        .filter(|value| !value.is_empty())
        .or_else(|| std::env::var_os("USERPROFILE").filter(|value| !value.is_empty()))?;
    Some(PathBuf::from(home).join(".ssh"))
}

/// List `*.pub` regular files in `ssh_dir`, sorted by file name.
///
/// - Subdirectories, non-`.pub` files, empty stems, and non-UTF-8 names are
///   ignored.
/// - Directory entries and file metadata are inspected; no key file is opened,
///   parsed, or fingerprinted here.
/// - A missing `ssh_dir` returns [`io::ErrorKind::NotFound`] and does not
///   create the directory, so a caller can present "no SSH directory yet".
/// - A candidate whose sibling private-key file is missing is still returned
///   (with `private_key_present == false`); it cannot authenticate until a
///   private key exists.
pub fn discover_ssh_public_keys(ssh_dir: &Path) -> io::Result<Vec<SshKeyCandidate>> {
    let mut candidates = Vec::new();
    for entry in fs::read_dir(ssh_dir)? {
        let entry = entry?;
        let file_name = entry.file_name();
        let Some(file_name) = file_name.to_str() else {
            continue;
        };
        let Some(stem) = file_name.strip_suffix(".pub") else {
            continue;
        };
        if stem.is_empty() {
            continue;
        }
        let public_key_path = entry.path();
        // Metadata only; follow a symlink if the public key is linked, but
        // never open the file.
        if !fs::metadata(&public_key_path)
            .map(|metadata| metadata.is_file())
            .unwrap_or(false)
        {
            continue;
        }
        let private_key_path = ssh_dir.join(stem);
        let private_key_present = fs::metadata(&private_key_path)
            .map(|metadata| metadata.is_file())
            .unwrap_or(false);
        candidates.push(SshKeyCandidate {
            public_key_path,
            private_key_path,
            private_key_present,
        });
    }
    candidates.sort_by(|left, right| {
        left.public_key_path
            .file_name()
            .cmp(&right.public_key_path.file_name())
    });
    Ok(candidates)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discovers_public_key_files_without_reading_key_contents() {
        let directory = tempfile::tempdir().expect("temp directory");
        let ssh = directory.path().join(".ssh");
        fs::create_dir(&ssh).expect("create .ssh");

        // Deliberately invalid key bytes: discovery must never parse either
        // the private or the public file.
        fs::write(ssh.join("id_ed25519"), [0_u8, 1, 2, 255, 254]).expect("write private sentinel");
        fs::write(ssh.join("id_ed25519.pub"), b"not a real public key").expect("write public key");
        fs::write(ssh.join("work_ecdsa.pub"), b"ssh-ed25519 AAAA")
            .expect("write orphan public key");
        fs::write(ssh.join("config"), b"Host github.com\n").expect("write config");
        fs::create_dir(ssh.join("id_rsa.pub")).expect("create directory with .pub name");
        fs::write(ssh.join(".pub"), b"").expect("write empty-stem file");

        let discovered = discover_ssh_public_keys(&ssh).expect("discover keys");
        let names = discovered
            .iter()
            .map(|candidate| {
                candidate
                    .public_key_path
                    .file_name()
                    .expect("file name")
                    .to_string_lossy()
                    .into_owned()
            })
            .collect::<Vec<_>>();

        assert_eq!(names, vec!["id_ed25519.pub", "work_ecdsa.pub"]);
        assert_eq!(discovered[0].public_key_path, ssh.join("id_ed25519.pub"));
        assert_eq!(discovered[0].private_key_path, ssh.join("id_ed25519"));
        assert!(discovered[0].private_key_present);
        assert_eq!(discovered[1].public_key_path, ssh.join("work_ecdsa.pub"));
        assert_eq!(discovered[1].private_key_path, ssh.join("work_ecdsa"));
        assert!(!discovered[1].private_key_present);
    }

    #[test]
    fn a_missing_ssh_directory_is_not_created() {
        let directory = tempfile::tempdir().expect("temp directory");
        let ssh = directory.path().join("absent");
        let error = discover_ssh_public_keys(&ssh).expect_err("missing directory must fail");
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
        assert!(!ssh.exists(), "discovery must not create the SSH directory");
    }

    #[test]
    fn an_empty_ssh_directory_has_no_candidates() {
        let directory = tempfile::tempdir().expect("temp directory");
        let discovered = discover_ssh_public_keys(directory.path()).expect("discover keys");
        assert!(discovered.is_empty());
    }

    #[test]
    fn ssh_directory_is_under_the_given_home() {
        let directory = tempfile::tempdir().expect("temp directory");
        assert_eq!(
            ssh_directory(directory.path()),
            directory.path().join(".ssh")
        );
    }
}
