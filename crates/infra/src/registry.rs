//! SQLite-backed persistence for the local repository registry and non-sensitive preferences.
//!
//! [`Registry`] is the durable replacement for the desktop app's in-memory repository list. It
//! wraps one SQLite connection opened at a caller-supplied path, applies forward-only schema
//! migrations automatically and exposes typed operations for repository records and string
//! preferences. It knows nothing about Git services or the UI's `expected_revision` token; those
//! remain owned by their existing layers.
//!
//! # Scope and security
//!
//! Only non-sensitive data belongs here: repository paths, optional display aliases, ordering
//! timestamps/sequences and plain string preferences. The database is not encrypted and this
//! module is **not** a secret store. Never pass credentials, OAuth tokens, private keys or other
//! authentication material to any method; keep those in the operating system keychain. The
//! schema deliberately has no credential columns (see the `sqlite_registry` integration tests).
//!
//! # Path identity
//!
//! Repository paths must be absolute and valid Unicode. The original spelling is stored and
//! returned verbatim (no trimming, no lossy conversion); non-Unicode paths are rejected with
//! [`RegistryError::PathNotUnicode`] rather than being stored with replacement characters.
//! Duplicate detection uses a derived comparison key. A path that currently exists is first
//! resolved to its filesystem canonical location for that key, so alternate spellings of the
//! same directory — Windows 8.3 short names, `/` vs `\`, trailing separators, interior `.`
//! components, verbatim drive prefixes, symlinks and macOS `/var` aliases — all map to one
//! registry entry. A missing path falls back to a lexical key. On Windows remaining components
//! are compared case-insensitively (Unicode lowercase); on other platforms comparison is
//! case-sensitive. Canonicalisation applies only to the key: the first spelling supplied is
//! stored and returned verbatim, and it is what the app should open.
//!
//! # Ordering and identifiers
//!
//! [`RepositoryId`] values come from SQLite `AUTOINCREMENT` and are never reused after a
//! removal. [`Registry::list_repositories`] orders by most recent activity first: adding a
//! repository counts as its first activity and [`Registry::touch_repository`] moves it to the
//! front. The relative order comes from a persisted monotonic sequence, not wall-clock time, so
//! it stays deterministic even when several operations happen in the same millisecond or the
//! clock moves backwards. [`RepositoryRecord::added_at`] and
//! [`RepositoryRecord::last_opened_at`] are wall-clock Unix milliseconds for display only;
//! `added_at` never changes.
//!
//! # Schema and migrations
//!
//! The schema version lives in SQLite's `user_version` header field and is exposed as
//! [`SCHEMA_VERSION`] / [`Registry::schema_version`]. Each pending migration runs in its own
//! transaction that includes the `user_version` update: a failed migration leaves the previous
//! version and schema untouched. Opening a database written by a newer build fails with
//! [`RegistryError::UnsupportedSchema`] instead of modifying it. Reopening a current database is
//! a no-op. Migrations are definitional (`const` SQL in this module), so callers never pass SQL.
//!
//! # Threading and backup
//!
//! All calls are synchronous and may block while SQLite waits for a lock (the connection uses a
//! five second busy timeout). Run them on a blocking thread or the app's owning thread; a
//! `Registry` is not internally synchronised, so serialise access to one handle. Every mutating
//! method takes `&mut self`. [`Registry::backup_to`] uses SQLite's online backup API to write a
//! consistent snapshot that can be opened with [`Registry::open`].
//!
//! # Example
//!
//! ```no_run
//! use std::path::Path;
//! use ghd_infra::registry::Registry;
//!
//! fn open_example() -> Result<(), ghd_infra::registry::RegistryError> {
//!     let mut registry = Registry::open("app-data/registry.sqlite3")?;
//!     let record = registry.add_or_get_repository(Path::new("/home/user/src/project"))?;
//!     registry.set_repository_alias(record.id, Some("Project"))?;
//!     let opened = registry.touch_repository(record.id)?;
//!     let _timestamp = opened.last_opened_at;
//!     let last_opened = opened.id.to_string();
//!     registry.set_preferences(&[("ui.theme", "dark"), ("ui.last_repository", &last_opened)])?;
//!     registry.backup_to("app-data/registry-backup.sqlite3")?;
//!     Ok(())
//! }
//! ```

use std::fmt;
use std::fs;
#[cfg(windows)]
use std::path::Prefix;
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rusqlite::backup::Backup;
use rusqlite::{Connection, OpenFlags, OptionalExtension, TransactionBehavior, params};

/// Schema migration applied to a version-0 (new) database.
///
/// * `repositories.path` keeps the original spelling; `path_key` is the derived identity used by
///   the unique constraint (see the module docs).
/// * `added_seq` and `last_opened_seq` draw from one monotonic sequence; the latter is `NULL`
///   until the repository is touched. Ordering never relies on wall-clock timestamps.
/// * `preferences` is a plain string map and intentionally has no credential-like columns.
const MIGRATION_1_SQL: &str = r#"
CREATE TABLE repositories (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    path TEXT NOT NULL,
    path_key TEXT NOT NULL UNIQUE,
    alias TEXT,
    added_at INTEGER NOT NULL,
    last_opened_at INTEGER,
    added_seq INTEGER NOT NULL,
    last_opened_seq INTEGER
);

CREATE TABLE preferences (
    key TEXT PRIMARY KEY NOT NULL,
    value TEXT NOT NULL
) WITHOUT ROWID;
"#;

/// A single forward migration. The version is the `user_version` to record once `sql` succeeded.
#[derive(Debug, Clone, Copy)]
struct Migration {
    version: u32,
    sql: &'static str,
}

/// All migrations in ascending, contiguous order. Append a new entry and bump
/// [`SCHEMA_VERSION`] (which is derived from this list) to upgrade existing databases.
const MIGRATIONS: &[Migration] = &[Migration {
    version: 1,
    sql: MIGRATION_1_SQL,
}];

/// The schema version this build creates and understands.
///
/// It is the value stored in `PRAGMA user_version` and returned by [`Registry::schema_version`].
/// Databases with a higher value are rejected by [`Registry::open`].
pub const SCHEMA_VERSION: u32 = MIGRATIONS[MIGRATIONS.len() - 1].version;

const REPOSITORY_COLUMNS: &str = "id, path, alias, added_at, last_opened_at";
const PREFERENCE_UPSERT_SQL: &str = "INSERT INTO preferences (key, value) VALUES (?1, ?2) \
     ON CONFLICT(key) DO UPDATE SET value = excluded.value";

/// Stable identifier of a repository record.
///
/// The value is assigned by SQLite `AUTOINCREMENT`: it survives reopening the database and is
/// never reused for another repository after `remove_repository` deletes the record.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct RepositoryId(i64);

impl RepositoryId {
    /// Wraps a raw database value, for example one previously persisted by the caller.
    ///
    /// The value is not validated; looking it up simply yields no record when it does not exist.
    pub const fn from_raw(raw: i64) -> Self {
        Self(raw)
    }

    /// Returns the raw database value.
    pub const fn as_i64(self) -> i64 {
        self.0
    }
}

impl fmt::Display for RepositoryId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(formatter)
    }
}

/// A repository entry stored in the registry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepositoryRecord {
    /// Stable record id; never reused after removal.
    pub id: RepositoryId,
    /// Absolute repository path exactly as supplied when it was first registered.
    pub path: PathBuf,
    /// Optional display alias, trimmed of surrounding whitespace. `None` when unset.
    pub alias: Option<String>,
    /// Wall-clock Unix time in milliseconds when the repository was registered; never changes.
    pub added_at: i64,
    /// Wall-clock Unix time in milliseconds of the most recent
    /// [`Registry::touch_repository`], or `None` if it was never touched.
    pub last_opened_at: Option<i64>,
}

/// Everything that can go wrong in the registry persistence layer.
#[derive(Debug, thiserror::Error)]
pub enum RegistryError {
    /// SQLite reported an error: an I/O failure, a lock timeout, a constraint violation from a
    /// raw-SQL caller, or an incompatible database object.
    #[error("SQLite error: {0}")]
    Sqlite(#[from] rusqlite::Error),

    /// A directory needed for the registry database or a backup destination could not be
    /// created.
    #[error("failed to create the registry database directory: {0}")]
    Io(#[from] std::io::Error),

    /// The database has a schema version newer than this build understands. It was left
    /// untouched.
    #[error(
        "unsupported registry schema version {found}; this build supports up to version {supported}"
    )]
    UnsupportedSchema { found: i64, supported: u32 },

    /// A schema migration failed. Its transaction, including the `user_version` bump and every
    /// statement of that migration, was rolled back.
    #[error("registry migration to schema version {version} failed: {source}")]
    Migration {
        version: u32,
        #[source]
        source: rusqlite::Error,
    },

    /// The compiled-in migration list is not contiguous and ascending. This is a bug in this
    /// crate, not a property of user data.
    #[error("registry migrations are not contiguous: expected version {expected}, found {found}")]
    InvalidMigrationList { expected: u32, found: u32 },

    /// The supplied database or backup path was empty.
    #[error("registry database path must not be empty")]
    InvalidDatabasePath,

    /// A repository path was empty or contained a NUL byte.
    #[error("repository path must not be empty or contain a NUL byte")]
    InvalidPath,

    /// A repository path was relative. Only absolute paths are persisted.
    #[error("repository path must be absolute: {}", .0.display())]
    PathNotAbsolute(PathBuf),

    /// A repository path could not be represented losslessly as UTF-8 text and was rejected.
    #[error("repository path is not valid Unicode and cannot be stored losslessly: {:?}", .0)]
    PathNotUnicode(PathBuf),

    /// The same repository path, according to the platform comparison key, is already
    /// registered. The error carries the id of the existing record.
    #[error("repository path is already registered with repository id {existing_id}")]
    DuplicatePath { existing_id: RepositoryId },

    /// No repository has this id.
    #[error("repository {id} was not found")]
    RepositoryNotFound { id: RepositoryId },

    /// A preference key was empty or contained a NUL byte. Keys are otherwise opaque.
    #[error("preference key must not be empty or contain a NUL byte")]
    InvalidPreferenceKey,

    /// A backup destination resolved to the database that is currently open.
    #[error("backup destination must not be the open registry database: {}", .0.display())]
    BackupToSelf(PathBuf),

    /// A restore source resolved to the database that is currently open.
    #[error("restore snapshot must not be the open registry database: {}", .0.display())]
    RestoreFromSelf(PathBuf),
}

impl fmt::Debug for Registry {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Registry")
            .field("path", &self.path)
            .finish_non_exhaustive()
    }
}

/// A handle to a SQLite registry database.
///
/// Create one with [`Registry::open`] (or [`Registry::open_in_memory`] for tests). Opening runs
/// pending migrations; all later operations use the same connection. The handle is not
/// internally synchronised: sharing it between threads requires an external mutex, and every
/// mutating method takes `&mut self`. It is a blocking API; keep it off a UI event loop if
/// queries can contend with another process.
pub struct Registry {
    connection: Connection,
    /// Database file this handle was opened from, used to refuse a backup onto itself.
    /// `None` for in-memory registries.
    path: Option<PathBuf>,
}

impl Registry {
    /// Opens the registry database at `path`, creating the file and missing parent directories
    /// if needed, and applies any pending schema migrations.
    ///
    /// A fresh file is initialised at [`SCHEMA_VERSION`]. An existing current database is
    /// opened without writing a migration. A database with a newer `user_version` fails with
    /// [`RegistryError::UnsupportedSchema`] and is not modified.
    ///
    /// # Errors
    ///
    /// * [`RegistryError::InvalidDatabasePath`] if `path` is empty.
    /// * [`RegistryError::Io`] if a parent directory cannot be created.
    /// * [`RegistryError::Migration`] if a migration fails; that migration is rolled back.
    /// * [`RegistryError::UnsupportedSchema`] for a newer schema.
    /// * [`RegistryError::Sqlite`] for other SQLite failures (for example `path` is a directory
    ///   or an existing database has conflicting tables).
    pub fn open(path: impl AsRef<Path>) -> Result<Self, RegistryError> {
        let path = path.as_ref();
        if path.as_os_str().is_empty() {
            return Err(RegistryError::InvalidDatabasePath);
        }
        if let Some(parent) = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
        {
            fs::create_dir_all(parent)?;
        }
        let mut connection = Connection::open(path)?;
        configure_connection(&connection)?;
        run_migrations(&mut connection, MIGRATIONS)?;
        Ok(Self {
            connection,
            path: Some(path.to_path_buf()),
        })
    }

    /// Opens a new, private in-memory registry initialised at [`SCHEMA_VERSION`].
    ///
    /// Nothing is read from or written to disk; the data disappears when the handle is dropped.
    /// This is intended for tests and previews. Use [`Registry::open`] for durable app data.
    ///
    /// # Errors
    ///
    /// Returns [`RegistryError::Sqlite`] or [`RegistryError::Migration`] if SQLite cannot create
    /// or initialise the in-memory database.
    pub fn open_in_memory() -> Result<Self, RegistryError> {
        let mut connection = Connection::open_in_memory()?;
        configure_connection(&connection)?;
        run_migrations(&mut connection, MIGRATIONS)?;
        Ok(Self {
            connection,
            path: None,
        })
    }

    /// Returns the database schema version recorded in `PRAGMA user_version`.
    ///
    /// For a handle returned by [`Registry::open`] this equals [`SCHEMA_VERSION`].
    ///
    /// # Errors
    ///
    /// Returns [`RegistryError::Sqlite`] if the pragma cannot be read, or
    /// [`RegistryError::UnsupportedSchema`] if the stored value is negative or otherwise cannot
    /// be represented as a supported schema version.
    pub fn schema_version(&self) -> Result<u32, RegistryError> {
        let found: i64 = self
            .connection
            .pragma_query_value(None, "user_version", |row| row.get(0))?;
        u32::try_from(found).map_err(|_| RegistryError::UnsupportedSchema {
            found,
            supported: SCHEMA_VERSION,
        })
    }

    /// Lists all repositories in display order: most recent activity first.
    ///
    /// Adding a repository counts as activity, as does [`Registry::touch_repository`]; a touched
    /// record moves to the front. The order is based on a persisted sequence, never on
    /// wall-clock timestamps, and is deterministic. Ties (which should not occur) fall back to
    /// ascending id.
    ///
    /// # Errors
    ///
    /// Returns [`RegistryError::Sqlite`] if the query fails or a stored path/alias is not valid
    /// text.
    pub fn list_repositories(&self) -> Result<Vec<RepositoryRecord>, RegistryError> {
        let mut statement = self.connection.prepare(&format!(
            "SELECT {REPOSITORY_COLUMNS} FROM repositories \
             ORDER BY COALESCE(last_opened_seq, added_seq) DESC, id ASC"
        ))?;
        let rows = statement.query_map([], repository_from_row)?;
        let records = rows.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(records)
    }

    /// Returns the repository with `id`, or `None` if it does not exist.
    ///
    /// # Errors
    ///
    /// Returns [`RegistryError::Sqlite`] if the query fails or stored text is invalid.
    pub fn get_repository(
        &self,
        id: RepositoryId,
    ) -> Result<Option<RepositoryRecord>, RegistryError> {
        Ok(find_repository_by_id(&self.connection, id)?)
    }

    /// Looks up a repository by path using the same identity rules as [`Registry::add_repository`],
    /// without inserting anything.
    ///
    /// The path does not need to exist on disk. It must be absolute and valid Unicode even when
    /// no record matches.
    ///
    /// # Errors
    ///
    /// Returns [`RegistryError::InvalidPath`], [`RegistryError::PathNotAbsolute`] or
    /// [`RegistryError::PathNotUnicode`] for an invalid path, and [`RegistryError::Sqlite`] if
    /// the query fails.
    pub fn find_repository_by_path(
        &self,
        path: &Path,
    ) -> Result<Option<RepositoryRecord>, RegistryError> {
        let (_, key) = repository_identity(path)?;
        Ok(find_repository_by_key(&self.connection, &key)?)
    }

    /// Registers a new repository and returns its record, which becomes the first item in
    /// [`Registry::list_repositories`].
    ///
    /// The path is stored verbatim (see the module docs for identity rules). The alias starts as
    /// `None`, `added_at` is the current wall-clock time in Unix milliseconds, and
    /// `last_opened_at` is `None`.
    ///
    /// A path that is already registered is rejected with
    /// [`RegistryError::DuplicatePath`]` { existing_id }`; nothing is changed (not the alias, not
    /// the activity order, and no id is consumed). Use [`Registry::add_or_get_repository`] when
    /// either outcome is acceptable.
    ///
    /// # Errors
    ///
    /// Returns [`RegistryError::InvalidPath`], [`RegistryError::PathNotAbsolute`] or
    /// [`RegistryError::PathNotUnicode`] for an invalid path, [`RegistryError::DuplicatePath`]
    /// for an existing path, and [`RegistryError::Sqlite`] for database failures.
    pub fn add_repository(&mut self, path: &Path) -> Result<RepositoryRecord, RegistryError> {
        self.insert_repository(path, DuplicatePolicy::Reject)
    }

    /// Returns the existing repository for `path`, or registers it if it is new.
    ///
    /// This is the idempotent "open a repository" entry point. An existing record is returned
    /// unchanged: it is **not** touched, so the caller decides when to call
    /// [`Registry::touch_repository`]. Path identity and validation are the same as in
    /// [`Registry::add_repository`].
    ///
    /// # Errors
    ///
    /// Returns [`RegistryError::InvalidPath`], [`RegistryError::PathNotAbsolute`] or
    /// [`RegistryError::PathNotUnicode`] for an invalid path, and [`RegistryError::Sqlite`] for
    /// database failures.
    pub fn add_or_get_repository(
        &mut self,
        path: &Path,
    ) -> Result<RepositoryRecord, RegistryError> {
        self.insert_repository(path, DuplicatePolicy::ReturnExisting)
    }

    /// Sets or clears a repository's display alias, returning the updated record.
    ///
    /// `Some(text)` is trimmed of leading/trailing Unicode whitespace; if nothing remains it is
    /// treated as clearing. `None` clears the alias. Aliases need not be unique and do not
    /// affect ordering or the stored path.
    ///
    /// # Errors
    ///
    /// Returns [`RegistryError::RepositoryNotFound`] if `id` does not exist, and
    /// [`RegistryError::Sqlite`] for database failures.
    pub fn set_repository_alias(
        &mut self,
        id: RepositoryId,
        alias: Option<&str>,
    ) -> Result<RepositoryRecord, RegistryError> {
        let alias = normalize_alias(alias);
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let updated = transaction.execute(
            "UPDATE repositories SET alias = ?1 WHERE id = ?2",
            params![alias.as_deref(), id.as_i64()],
        )?;
        if updated == 0 {
            return Err(RegistryError::RepositoryNotFound { id });
        }
        let record = find_repository_by_id(&transaction, id)?
            .ok_or(RegistryError::RepositoryNotFound { id })?;
        transaction.commit()?;
        Ok(record)
    }

    /// Marks a repository as opened now and moves it to the front of
    /// [`Registry::list_repositories`].
    ///
    /// `added_at` and the stored path/alias are unchanged. `last_opened_at` is set to the current
    /// wall-clock time in Unix milliseconds; ordering uses a separate monotonic sequence, so
    /// two touches in the same millisecond (or a backwards clock) still order deterministically.
    ///
    /// # Errors
    ///
    /// Returns [`RegistryError::RepositoryNotFound`] if `id` does not exist, and
    /// [`RegistryError::Sqlite`] for database failures.
    pub fn touch_repository(
        &mut self,
        id: RepositoryId,
    ) -> Result<RepositoryRecord, RegistryError> {
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let sequence = next_activity_sequence(&transaction)?;
        let opened_at = now_unix_millis();
        let updated = transaction.execute(
            "UPDATE repositories SET last_opened_at = ?1, last_opened_seq = ?2 WHERE id = ?3",
            params![opened_at, sequence, id.as_i64()],
        )?;
        if updated == 0 {
            return Err(RegistryError::RepositoryNotFound { id });
        }
        let record = find_repository_by_id(&transaction, id)?
            .ok_or(RegistryError::RepositoryNotFound { id })?;
        transaction.commit()?;
        Ok(record)
    }

    /// Removes a repository record, returning `true` if it existed and was removed.
    ///
    /// Removed ids are not reused. Preferences are independent and are left untouched; if the
    /// app stored a "last opened repository" preference, the caller should ignore or clear a
    /// value whose id no longer resolves.
    ///
    /// # Errors
    ///
    /// Returns [`RegistryError::Sqlite`] if the delete fails.
    pub fn remove_repository(&mut self, id: RepositoryId) -> Result<bool, RegistryError> {
        let deleted = self.connection.execute(
            "DELETE FROM repositories WHERE id = ?1",
            params![id.as_i64()],
        )?;
        Ok(deleted > 0)
    }

    /// Reads a string preference, or `None` when the key is not present.
    ///
    /// Keys are opaque: they are not trimmed or normalised. Empty values are valid and distinct
    /// from an absent key.
    ///
    /// # Errors
    ///
    /// Returns [`RegistryError::InvalidPreferenceKey`] for an empty key or one containing a NUL
    /// byte, and [`RegistryError::Sqlite`] if the query fails.
    pub fn get_preference(&self, key: &str) -> Result<Option<String>, RegistryError> {
        validate_preference_key(key)?;
        let value = self
            .connection
            .query_row(
                "SELECT value FROM preferences WHERE key = ?1",
                params![key],
                |row| row.get(0),
            )
            .optional()?;
        Ok(value)
    }

    /// Creates or replaces one string preference in a single atomic SQLite statement.
    ///
    /// The value is stored verbatim (no trimming) and may be empty. Preference data is not
    /// encrypted: never store credentials, tokens, private keys or other auth secrets here.
    ///
    /// # Errors
    ///
    /// Returns [`RegistryError::InvalidPreferenceKey`] for an empty key or one containing a NUL
    /// byte, and [`RegistryError::Sqlite`] if the upsert fails.
    pub fn set_preference(&mut self, key: &str, value: &str) -> Result<(), RegistryError> {
        validate_preference_key(key)?;
        self.connection
            .execute(PREFERENCE_UPSERT_SQL, params![key, value])?;
        Ok(())
    }

    /// Creates or replaces several string preferences atomically in one transaction.
    ///
    /// Either every pair is applied or none is: if any statement fails (for example a
    /// constraint added by tooling), the transaction is rolled back and the previous values
    /// remain. If the same key appears more than once, the last value in `entries` wins. Keys
    /// are validated before the transaction starts. An empty slice is a no-op.
    ///
    /// # Errors
    ///
    /// Returns [`RegistryError::InvalidPreferenceKey`] for an invalid key (before writing
    /// anything), and [`RegistryError::Sqlite`] if the transaction fails or cannot be committed.
    pub fn set_preferences(&mut self, entries: &[(&str, &str)]) -> Result<(), RegistryError> {
        for (key, _) in entries {
            validate_preference_key(key)?;
        }
        if entries.is_empty() {
            return Ok(());
        }
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        {
            let mut statement = transaction.prepare(PREFERENCE_UPSERT_SQL)?;
            for (key, value) in entries {
                statement.execute(params![key, value])?;
            }
        }
        transaction.commit()?;
        Ok(())
    }

    /// Removes one preference, returning `true` if it existed.
    ///
    /// # Errors
    ///
    /// Returns [`RegistryError::InvalidPreferenceKey`] for an empty key or one containing a NUL
    /// byte, and [`RegistryError::Sqlite`] if the delete fails.
    pub fn remove_preference(&mut self, key: &str) -> Result<bool, RegistryError> {
        validate_preference_key(key)?;
        let deleted = self
            .connection
            .execute("DELETE FROM preferences WHERE key = ?1", params![key])?;
        Ok(deleted > 0)
    }

    /// Writes a transactionally consistent snapshot of this registry database to `destination`
    /// using SQLite's online backup API.
    ///
    /// The snapshot contains the schema version, repositories and preferences. Missing parent
    /// directories of `destination` are created. An existing file at `destination` is replaced
    /// by the snapshot; opening the snapshot with [`Registry::open`] is the supported restore
    /// path. The live registry stays open and usable during and after the backup.
    ///
    /// Backing up onto the database this handle was opened from is refused with
    /// [`RegistryError::BackupToSelf`] (symlinks are resolved for this check; hard links are not
    /// detected). An in-memory registry can be backed up to a file.
    ///
    /// # Errors
    ///
    /// Returns [`RegistryError::InvalidDatabasePath`] for an empty destination,
    /// [`RegistryError::BackupToSelf`] when the destination is this open database,
    /// [`RegistryError::Io`] if a parent directory cannot be created, and
    /// [`RegistryError::Sqlite`] if SQLite cannot open or complete the backup. The destination
    /// is not guaranteed to be intact after a failed backup.
    pub fn backup_to(&self, destination: impl AsRef<Path>) -> Result<(), RegistryError> {
        let destination = destination.as_ref();
        if destination.as_os_str().is_empty() {
            return Err(RegistryError::InvalidDatabasePath);
        }
        if let Some(source) = self.path.as_deref()
            && paths_resolve_to_same_file(source, destination)
        {
            return Err(RegistryError::BackupToSelf(destination.to_path_buf()));
        }
        if let Some(parent) = destination
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
        {
            fs::create_dir_all(parent)?;
        }
        let mut destination_connection = Connection::open(destination)?;
        destination_connection.busy_timeout(Duration::from_secs(5))?;
        let backup = Backup::new(&self.connection, &mut destination_connection)?;
        backup.run_to_completion(5, Duration::from_millis(25), None)?;
        Ok(())
    }

    /// Replaces this registry's repositories, aliases, preferences and schema version with
    /// a snapshot created by [`Registry::backup_to`].
    ///
    /// The source is opened read-only and validated before the live connection is touched:
    /// its `user_version` must equal [`SCHEMA_VERSION`] and the required repository and
    /// preference columns must be readable. The copy then uses SQLite's online backup API.
    /// The live registry keeps the same database path and connection.
    ///
    /// Restoring from the database this handle was opened from is refused with
    /// [`RegistryError::RestoreFromSelf`] (symlinks are resolved; hard links are not detected).
    ///
    /// # Errors
    ///
    /// Returns [`RegistryError::InvalidDatabasePath`] for an empty source,
    /// [`RegistryError::RestoreFromSelf`] when the source is this open database,
    /// [`RegistryError::UnsupportedSchema`] when the snapshot is from another schema version,
    /// and [`RegistryError::Sqlite`] if the snapshot cannot be opened, validated or copied.
    pub fn restore_from(&mut self, source: impl AsRef<Path>) -> Result<(), RegistryError> {
        let source = source.as_ref();
        if source.as_os_str().is_empty() {
            return Err(RegistryError::InvalidDatabasePath);
        }
        if let Some(destination) = self.path.as_deref()
            && paths_resolve_to_same_file(source, destination)
        {
            return Err(RegistryError::RestoreFromSelf(source.to_path_buf()));
        }

        let source_connection =
            Connection::open_with_flags(source, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        let found: i64 =
            source_connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
        if found != i64::from(SCHEMA_VERSION) {
            return Err(RegistryError::UnsupportedSchema {
                found,
                supported: SCHEMA_VERSION,
            });
        }
        let mut repositories = source_connection.prepare(
            "SELECT id, path, path_key, alias, added_at, last_opened_at, added_seq, last_opened_seq \
             FROM repositories LIMIT 0",
        )?;
        let _ = repositories.query([])?.next()?;
        let mut preferences =
            source_connection.prepare("SELECT key, value FROM preferences LIMIT 0")?;
        let _ = preferences.query([])?.next()?;

        let backup = Backup::new(&source_connection, &mut self.connection)?;
        backup.run_to_completion(5, Duration::from_millis(25), None)?;
        Ok(())
    }

    fn insert_repository(
        &mut self,
        path: &Path,
        duplicate: DuplicatePolicy,
    ) -> Result<RepositoryRecord, RegistryError> {
        let (path_text, path_key) = repository_identity(path)?;
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if let Some(existing) = find_repository_by_key(&transaction, &path_key)? {
            return match duplicate {
                DuplicatePolicy::Reject => Err(RegistryError::DuplicatePath {
                    existing_id: existing.id,
                }),
                DuplicatePolicy::ReturnExisting => {
                    transaction.commit()?;
                    Ok(existing)
                }
            };
        }
        let added_at = now_unix_millis();
        let added_seq = next_activity_sequence(&transaction)?;
        transaction.execute(
            "INSERT INTO repositories \
                 (path, path_key, alias, added_at, last_opened_at, added_seq, last_opened_seq) \
             VALUES (?1, ?2, NULL, ?3, NULL, ?4, NULL)",
            params![path_text.as_str(), path_key.as_str(), added_at, added_seq],
        )?;
        let id = RepositoryId(transaction.last_insert_rowid());
        transaction.commit()?;
        Ok(RepositoryRecord {
            id,
            path: PathBuf::from(path_text),
            alias: None,
            added_at,
            last_opened_at: None,
        })
    }
}

/// What [`Registry::insert_repository`] should do when the path identity already exists.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DuplicatePolicy {
    Reject,
    ReturnExisting,
}

fn configure_connection(connection: &Connection) -> Result<(), RegistryError> {
    connection.busy_timeout(Duration::from_secs(5))?;
    connection.pragma_update(None, "foreign_keys", "ON")?;
    Ok(())
}

/// Applies every migration newer than the recorded `user_version`, one transaction each.
///
/// `migrations` must be ascending and contiguous starting at 1; the returned value is the
/// resulting schema version. `UnsupportedSchema` is returned before any write when the database
/// is newer than the list. The same function is exercised with synthetic migrations by the unit
/// tests.
fn run_migrations(
    connection: &mut Connection,
    migrations: &[Migration],
) -> Result<u32, RegistryError> {
    let found: i64 = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
    let supported = migrations.last().map_or(0, |migration| migration.version);
    if found < 0 || found > i64::from(supported) {
        return Err(RegistryError::UnsupportedSchema { found, supported });
    }
    let mut current = found as u32;
    for migration in migrations {
        if migration.version <= current {
            continue;
        }
        if migration.version != current + 1 {
            return Err(RegistryError::InvalidMigrationList {
                expected: current + 1,
                found: migration.version,
            });
        }
        let fail = |source: rusqlite::Error| RegistryError::Migration {
            version: migration.version,
            source,
        };
        let transaction = connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(fail)?;
        transaction.execute_batch(migration.sql).map_err(fail)?;
        transaction
            .pragma_update(None, "user_version", i64::from(migration.version))
            .map_err(fail)?;
        transaction.commit().map_err(fail)?;
        current = migration.version;
    }
    Ok(current)
}

fn repository_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<RepositoryRecord> {
    Ok(RepositoryRecord {
        id: RepositoryId(row.get(0)?),
        path: PathBuf::from(row.get::<_, String>(1)?),
        alias: row.get(2)?,
        added_at: row.get(3)?,
        last_opened_at: row.get(4)?,
    })
}

fn find_repository_by_id(
    connection: &Connection,
    id: RepositoryId,
) -> rusqlite::Result<Option<RepositoryRecord>> {
    connection
        .query_row(
            &format!("SELECT {REPOSITORY_COLUMNS} FROM repositories WHERE id = ?1"),
            params![id.as_i64()],
            repository_from_row,
        )
        .optional()
}

fn find_repository_by_key(
    connection: &Connection,
    path_key: &str,
) -> rusqlite::Result<Option<RepositoryRecord>> {
    connection
        .query_row(
            &format!("SELECT {REPOSITORY_COLUMNS} FROM repositories WHERE path_key = ?1"),
            params![path_key],
            repository_from_row,
        )
        .optional()
}

/// Returns the next value of the single activity sequence shared by adds and touches.
///
/// The sequence is derived from the rows themselves, so there is no extra counter to keep in
/// sync. A new value is always greater than every sequence currently stored, which makes the
/// activity ordering deterministic and independent of wall-clock time.
fn next_activity_sequence(connection: &Connection) -> rusqlite::Result<i64> {
    connection.query_row(
        "SELECT COALESCE(MAX(sequence), 0) + 1 FROM ( \
             SELECT added_seq AS sequence FROM repositories \
             UNION ALL \
             SELECT last_opened_seq AS sequence FROM repositories \
             WHERE last_opened_seq IS NOT NULL \
         )",
        [],
        |row| row.get(0),
    )
}

fn normalize_alias(alias: Option<&str>) -> Option<String> {
    alias
        .map(str::trim)
        .filter(|trimmed| !trimmed.is_empty())
        .map(str::to_owned)
}

fn validate_preference_key(key: &str) -> Result<(), RegistryError> {
    if key.is_empty() || key.contains('\0') {
        Err(RegistryError::InvalidPreferenceKey)
    } else {
        Ok(())
    }
}

fn now_unix_millis() -> i64 {
    match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(elapsed) => i64::try_from(elapsed.as_millis()).unwrap_or(i64::MAX),
        Err(_) => 0,
    }
}

/// Returns the stored path text and the derived comparison key for a repository path.
fn repository_identity(path: &Path) -> Result<(String, String), RegistryError> {
    if path.as_os_str().is_empty() {
        return Err(RegistryError::InvalidPath);
    }
    let text = path
        .to_str()
        .ok_or_else(|| RegistryError::PathNotUnicode(path.to_path_buf()))?;
    if text.contains('\0') {
        return Err(RegistryError::InvalidPath);
    }
    if !path.is_absolute() {
        return Err(RegistryError::PathNotAbsolute(path.to_path_buf()));
    }
    let key = comparison_key(path)?;
    Ok((text.to_owned(), key))
}

/// Returns the key used for repository identity.
///
/// Existing paths are canonicalised first so that short names, symlinks, separator styles and
/// other filesystem aliases resolve to one entry; the stored path text is never rewritten.
fn comparison_key(path: &Path) -> Result<String, RegistryError> {
    match fs::canonicalize(path) {
        Ok(canonical) => lexical_comparison_key(&canonical),
        Err(_) => lexical_comparison_key(path),
    }
}

/// Normalises a validated path lexically into the key used for duplicate detection.
///
/// On Windows components are lowercased (Unicode lowercase) and path prefixes are canonicalised
/// without disturbing the original spelling stored elsewhere. Elsewhere comparison is
/// case-sensitive; only lexical differences such as separators and trailing slashes are folded.
#[cfg(windows)]
fn lexical_comparison_key(path: &Path) -> Result<String, RegistryError> {
    let mut parts: Vec<String> = Vec::new();
    for component in path.components() {
        let part = match component {
            Component::Prefix(prefix) => match prefix.kind() {
                Prefix::Disk(drive) | Prefix::VerbatimDisk(drive) => {
                    format!("{}:", (drive as char).to_ascii_lowercase())
                }
                Prefix::UNC(server, share) | Prefix::VerbatimUNC(server, share) => {
                    let server = server
                        .to_str()
                        .ok_or_else(|| RegistryError::PathNotUnicode(path.to_path_buf()))?
                        .to_lowercase();
                    let share = share
                        .to_str()
                        .ok_or_else(|| RegistryError::PathNotUnicode(path.to_path_buf()))?
                        .to_lowercase();
                    format!("//{server}/{share}")
                }
                _ => prefix
                    .as_os_str()
                    .to_str()
                    .ok_or_else(|| RegistryError::PathNotUnicode(path.to_path_buf()))?
                    .to_lowercase(),
            },
            Component::RootDir => String::new(),
            Component::CurDir => continue,
            Component::ParentDir => "..".to_owned(),
            Component::Normal(part) => part
                .to_str()
                .ok_or_else(|| RegistryError::PathNotUnicode(path.to_path_buf()))?
                .to_lowercase(),
        };
        parts.push(part);
    }
    Ok(parts.join("/"))
}

/// See the Windows variant; on this platform comparison stays case-sensitive.
#[cfg(not(windows))]
fn lexical_comparison_key(path: &Path) -> Result<String, RegistryError> {
    let mut parts: Vec<String> = Vec::new();
    for component in path.components() {
        match component {
            Component::RootDir => parts.push("/".to_owned()),
            Component::CurDir => continue,
            Component::ParentDir => parts.push("..".to_owned()),
            Component::Normal(part) => parts.push(
                part.to_str()
                    .ok_or_else(|| RegistryError::PathNotUnicode(path.to_path_buf()))?
                    .to_owned(),
            ),
            Component::Prefix(_) => {}
        }
    }
    Ok(parts.join("/"))
}

/// True only when both paths currently resolve to the same existing file.
fn paths_resolve_to_same_file(source: &Path, destination: &Path) -> bool {
    match (fs::canonicalize(source), fs::canonicalize(destination)) {
        (Ok(source), Ok(destination)) => source == destination,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn migration(version: u32, sql: &'static str) -> Migration {
        Migration { version, sql }
    }

    fn user_version(connection: &Connection) -> i64 {
        connection
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap()
    }

    fn table_exists(connection: &Connection, name: &str) -> bool {
        connection
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = ?1",
                [name],
                |row| row.get::<_, i64>(0),
            )
            .unwrap()
            > 0
    }

    #[test]
    fn shipped_migrations_are_contiguous_and_match_the_declared_version() {
        assert_eq!(
            MIGRATIONS.last().map(|item| item.version),
            Some(SCHEMA_VERSION)
        );
        for (index, item) in MIGRATIONS.iter().enumerate() {
            assert_eq!(item.version, index as u32 + 1);
        }
    }

    #[test]
    fn migration_runner_applies_versions_in_order_and_is_idempotent() {
        let mut connection = Connection::open_in_memory().unwrap();
        let migrations = [
            migration(
                1,
                "CREATE TABLE one (id INTEGER PRIMARY KEY); INSERT INTO one VALUES (11);",
            ),
            migration(
                2,
                "CREATE TABLE two (id INTEGER PRIMARY KEY); INSERT INTO two VALUES (22);",
            ),
        ];

        assert_eq!(run_migrations(&mut connection, &migrations).unwrap(), 2);
        assert_eq!(user_version(&connection), 2);
        assert_eq!(
            connection
                .query_row("SELECT id FROM one", [], |row| row.get::<_, i64>(0))
                .unwrap(),
            11
        );
        assert_eq!(
            connection
                .query_row("SELECT id FROM two", [], |row| row.get::<_, i64>(0))
                .unwrap(),
            22
        );

        // A current database is a no-op: no migration is replayed and data is untouched.
        assert_eq!(run_migrations(&mut connection, &migrations).unwrap(), 2);
        assert_eq!(
            connection
                .query_row("SELECT COUNT(*) FROM one", [], |row| row.get::<_, i64>(0))
                .unwrap(),
            1
        );
    }

    #[test]
    fn failed_migration_rolls_back_its_statements_and_version_bump() {
        let mut connection = Connection::open_in_memory().unwrap();
        let failing = [
            migration(
                1,
                "CREATE TABLE one (id INTEGER PRIMARY KEY); INSERT INTO one VALUES (11);",
            ),
            migration(
                2,
                "CREATE TABLE two (id INTEGER PRIMARY KEY); \
                 INSERT INTO missing_table VALUES (1);",
            ),
        ];

        let error = run_migrations(&mut connection, &failing).unwrap_err();
        assert!(matches!(error, RegistryError::Migration { version: 2, .. }));
        assert_eq!(user_version(&connection), 1);
        assert!(table_exists(&connection, "one"));
        assert!(
            !table_exists(&connection, "two"),
            "the first statement of the failing migration must be rolled back"
        );
        assert_eq!(
            connection
                .query_row("SELECT COUNT(*) FROM one", [], |row| row.get::<_, i64>(0))
                .unwrap(),
            1
        );

        let repaired = [
            failing[0],
            migration(2, "CREATE TABLE two (id INTEGER PRIMARY KEY);"),
        ];
        assert_eq!(run_migrations(&mut connection, &repaired).unwrap(), 2);
        assert_eq!(user_version(&connection), 2);
        assert!(table_exists(&connection, "two"));
    }

    #[test]
    fn failed_first_migration_leaves_version_zero_and_no_schema() {
        let mut connection = Connection::open_in_memory().unwrap();
        let failing = [migration(
            1,
            "CREATE TABLE one (id INTEGER PRIMARY KEY); INSERT INTO missing_table VALUES (1);",
        )];

        let error = run_migrations(&mut connection, &failing).unwrap_err();
        assert!(matches!(error, RegistryError::Migration { version: 1, .. }));
        assert_eq!(user_version(&connection), 0);
        assert!(!table_exists(&connection, "one"));
    }

    #[test]
    fn newer_schema_version_is_rejected_without_modification() {
        let mut connection = Connection::open_in_memory().unwrap();
        connection
            .pragma_update(None, "user_version", 99_i64)
            .unwrap();

        let error = run_migrations(
            &mut connection,
            &[migration(1, "CREATE TABLE one (id INTEGER PRIMARY KEY);")],
        )
        .unwrap_err();

        assert!(matches!(
            error,
            RegistryError::UnsupportedSchema {
                found: 99,
                supported: 1
            }
        ));
        assert_eq!(user_version(&connection), 99);
        assert!(!table_exists(&connection, "one"));
    }

    #[test]
    fn non_contiguous_migrations_are_rejected_after_earlier_versions() {
        let mut connection = Connection::open_in_memory().unwrap();
        let migrations = [
            migration(1, "CREATE TABLE one (id INTEGER PRIMARY KEY);"),
            migration(3, "CREATE TABLE three (id INTEGER PRIMARY KEY);"),
        ];

        let error = run_migrations(&mut connection, &migrations).unwrap_err();

        assert!(matches!(
            error,
            RegistryError::InvalidMigrationList {
                expected: 2,
                found: 3
            }
        ));
        assert_eq!(user_version(&connection), 1);
        assert!(table_exists(&connection, "one"));
        assert!(!table_exists(&connection, "three"));
    }

    #[cfg(windows)]
    #[test]
    fn windows_comparison_key_folds_case_separators_and_verbatim_drive_prefixes() {
        let expected = comparison_key(Path::new(r"C:\Work\Repo")).unwrap();
        for spelling in [
            r"c:\work\repo",
            r"C:/Work/Repo/",
            r"C:\Work\.\Repo",
            r"\\?\C:\Work\Repo",
        ] {
            assert_eq!(
                comparison_key(Path::new(spelling)).unwrap(),
                expected,
                "{spelling}"
            );
        }
        assert_ne!(
            comparison_key(Path::new(r"C:\Work\Repo")).unwrap(),
            comparison_key(Path::new(r"C:\Work\Other")).unwrap()
        );
    }

    #[cfg(not(windows))]
    #[test]
    fn unix_comparison_key_keeps_case_and_folds_lexical_separators() {
        assert_eq!(
            comparison_key(Path::new("/srv/Repo")).unwrap(),
            comparison_key(Path::new("/srv/./Repo/")).unwrap()
        );
        assert_ne!(
            comparison_key(Path::new("/srv/Repo")).unwrap(),
            comparison_key(Path::new("/srv/repo")).unwrap()
        );
    }

    #[test]
    fn comparison_key_uses_the_filesystem_canonical_spelling_for_existing_paths() {
        let dir = tempfile::tempdir().expect("tempdir");
        let repo = dir.path().join("Repo Alpha");
        fs::create_dir_all(&repo).expect("create repository directory");
        let canonical = fs::canonicalize(&repo).expect("canonicalize repository directory");

        assert_eq!(
            comparison_key(&repo).expect("key for the original spelling"),
            comparison_key(&canonical).expect("key for the canonical spelling"),
            "an alias like a Windows 8.3 short name or macOS /var prefix is the same repository"
        );
    }

    #[cfg(unix)]
    #[test]
    fn comparison_key_resolves_a_symlink_to_a_directory() {
        let dir = tempfile::tempdir().expect("tempdir");
        let repo = dir.path().join("repo");
        fs::create_dir_all(&repo).expect("create repository directory");
        let link = dir.path().join("repo-link");
        std::os::unix::fs::symlink(&repo, &link).expect("create repository symlink");

        assert_eq!(
            comparison_key(&repo).expect("key for the real directory"),
            comparison_key(&link).expect("key for the symlinked directory"),
            "a symlink to a repository is the same repository"
        );
    }
}
