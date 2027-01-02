//! Integration tests for `ghd_infra::registry` (SQLite repository registry and preferences).
//!
//! Every test creates its own `tempfile::TempDir`; nothing here reads or writes the real user
//! profile, `%APPDATA%`, `$HOME`, or the desktop app's state.

use std::fs;
use std::path::{Path, PathBuf};

use ghd_infra::registry::{Registry, RegistryError, RepositoryId, SCHEMA_VERSION};
use tempfile::TempDir;

fn db_path(dir: &TempDir) -> PathBuf {
    dir.path().join("registry.sqlite3")
}

fn repo_path(dir: &TempDir, name: &str) -> PathBuf {
    dir.path().join(name)
}

fn ids(registry: &Registry) -> Vec<RepositoryId> {
    registry
        .list_repositories()
        .expect("list repositories")
        .into_iter()
        .map(|record| record.id)
        .collect()
}

fn raw_connection(path: &Path) -> rusqlite::Connection {
    rusqlite::Connection::open(path).expect("open raw SQLite connection")
}

fn user_tables(connection: &rusqlite::Connection) -> Vec<String> {
    let mut statement = connection
        .prepare(
            "SELECT name FROM sqlite_master \
             WHERE type = 'table' AND name NOT LIKE 'sqlite_%' ORDER BY name",
        )
        .expect("prepare table listing");
    let rows = statement
        .query_map([], |row| row.get::<_, String>(0))
        .expect("query table listing");
    rows.collect::<Result<Vec<_>, _>>()
        .expect("read table names")
}

fn table_columns(connection: &rusqlite::Connection, table: &str) -> Vec<String> {
    let mut statement = connection
        .prepare(&format!("PRAGMA table_info({table})"))
        .expect("prepare PRAGMA table_info");
    let rows = statement
        .query_map([], |row| row.get::<_, String>(1))
        .expect("query PRAGMA table_info");
    rows.collect::<Result<Vec<_>, _>>()
        .expect("read column names")
}

fn user_version(connection: &rusqlite::Connection) -> i64 {
    connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .expect("read user_version")
}

#[test]
fn new_database_is_created_with_the_current_schema_version() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir
        .path()
        .join("nested")
        .join("state")
        .join("registry.sqlite3");
    assert!(!path.exists());

    let registry = Registry::open(&path).expect("open a new registry");
    assert_eq!(
        registry.schema_version().expect("schema version"),
        SCHEMA_VERSION
    );
    assert!(
        registry
            .list_repositories()
            .expect("list repositories")
            .is_empty()
    );
    assert_eq!(
        registry.get_preference("ui.theme").expect("get preference"),
        None
    );
    drop(registry);

    assert!(
        path.is_file(),
        "open must create the database file and missing parent directories"
    );
    let raw = raw_connection(&path);
    assert_eq!(user_version(&raw), i64::from(SCHEMA_VERSION));
    assert_eq!(user_tables(&raw), vec!["preferences", "repositories"]);
    let integrity: String = raw
        .query_row("PRAGMA integrity_check", [], |row| row.get(0))
        .expect("PRAGMA integrity_check");
    assert_eq!(integrity, "ok");
}

#[test]
fn repository_and_preferences_persist_across_close_and_reopen() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = db_path(&dir);
    let repo = repo_path(&dir, "仓库-Ünïcode-📁");

    let mut registry = Registry::open(&path).expect("open registry");
    let added = registry.add_repository(&repo).expect("add repository");
    let named = registry
        .set_repository_alias(added.id, Some("  My 项目  "))
        .expect("set alias");
    assert_eq!(named.alias.as_deref(), Some("My 项目"));
    let touched = registry
        .touch_repository(added.id)
        .expect("touch repository");
    registry
        .set_preference("ui.theme", "dark")
        .expect("set preference");
    let last_opened = added.id.to_string();
    registry
        .set_preferences(&[("ui.last_repository", last_opened.as_str())])
        .expect("set preference batch");
    let expected = registry.list_repositories().expect("list repositories");
    drop(registry);

    // Reopening twice (and reopening is idempotent) must not replay migrations or alter data.
    for _ in 0..2 {
        let reopened = Registry::open(&path).expect("reopen registry");
        assert_eq!(
            reopened.schema_version().expect("schema version"),
            SCHEMA_VERSION
        );
        assert_eq!(
            reopened.list_repositories().expect("list repositories"),
            expected
        );
        let record = &expected[0];
        assert_eq!(record.id, added.id);
        assert_eq!(record.path, repo);
        assert_eq!(record.alias.as_deref(), Some("My 项目"));
        assert_eq!(record.added_at, added.added_at);
        assert_eq!(record.last_opened_at, touched.last_opened_at);
        assert!(record.last_opened_at.is_some());
        assert_eq!(
            reopened
                .get_preference("ui.theme")
                .expect("get preference")
                .as_deref(),
            Some("dark")
        );
        let stored_last_opened = reopened
            .get_preference("ui.last_repository")
            .expect("get preference");
        assert_eq!(stored_last_opened, Some(last_opened.clone()));
        drop(reopened);
    }
}

#[test]
fn repository_crud_uses_stable_ids_and_recent_activity_order() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = db_path(&dir);
    let repo_a = repo_path(&dir, "alpha");
    let repo_b = repo_path(&dir, "beta");
    let repo_c = repo_path(&dir, "gamma");
    let repo_d = repo_path(&dir, "delta");

    let mut registry = Registry::open(&path).expect("open registry");
    let a = registry.add_repository(&repo_a).expect("add alpha");
    let b = registry.add_repository(&repo_b).expect("add beta");
    let b_added_at = b.added_at;
    let c = registry.add_repository(&repo_c).expect("add gamma");

    assert_eq!(a.path, repo_a);
    assert_eq!(a.alias, None);
    assert_eq!(a.last_opened_at, None);
    assert!(a.added_at > 0);
    assert!(a.id.as_i64() > 0);
    assert!(a.id < b.id && b.id < c.id, "ids follow insertion order");
    assert_eq!(
        ids(&registry),
        vec![c.id, b.id, a.id],
        "the newest add counts as the most recent activity"
    );

    let a_added_at = a.added_at;
    let a = registry.touch_repository(a.id).expect("touch alpha");
    assert!(a.last_opened_at.is_some());
    assert_eq!(a.added_at, a_added_at, "touching never changes added_at");
    assert_eq!(
        ids(&registry),
        vec![a.id, c.id, b.id],
        "touching alpha moves it to the front"
    );

    let b = registry.touch_repository(b.id).expect("touch beta");
    assert_eq!(b.added_at, b_added_at, "touching never changes added_at");
    assert_eq!(ids(&registry), vec![b.id, a.id, c.id]);

    let c_named = registry
        .set_repository_alias(c.id, Some("  Research notes  "))
        .expect("set alias");
    assert_eq!(c_named.id, c.id);
    assert_eq!(c_named.path, repo_c);
    assert_eq!(c_named.alias.as_deref(), Some("Research notes"));
    assert_eq!(c_named.last_opened_at, c.last_opened_at);
    assert_eq!(
        ids(&registry),
        vec![b.id, a.id, c.id],
        "renaming must not change activity order"
    );
    assert_eq!(
        registry
            .get_repository(c.id)
            .expect("get repository")
            .expect("record exists")
            .alias
            .as_deref(),
        Some("Research notes")
    );
    let cleared = registry
        .set_repository_alias(c.id, Some("   "))
        .expect("clear alias with whitespace");
    assert_eq!(cleared.alias, None);
    let cleared = registry
        .set_repository_alias(c.id, None)
        .expect("clear alias with None");
    assert_eq!(cleared.alias, None);

    let found = registry
        .find_repository_by_path(&repo_b)
        .expect("find by path")
        .expect("beta is registered");
    assert_eq!(found.id, b.id);
    assert_eq!(
        registry
            .find_repository_by_path(&repo_path(&dir, "missing"))
            .expect("find missing path"),
        None
    );

    let missing = RepositoryId::from_raw(9_999_999);
    assert_eq!(registry.get_repository(missing).expect("get missing"), None);
    assert!(matches!(
        registry.set_repository_alias(missing, Some("x")),
        Err(RegistryError::RepositoryNotFound { id }) if id == missing
    ));
    assert!(matches!(
        registry.touch_repository(missing),
        Err(RegistryError::RepositoryNotFound { id }) if id == missing
    ));

    assert!(registry.remove_repository(b.id).expect("remove beta"));
    assert!(
        !registry.remove_repository(b.id).expect("remove beta again"),
        "removing a missing repository reports false"
    );
    assert_eq!(registry.get_repository(b.id).expect("get removed"), None);
    assert_eq!(
        registry
            .find_repository_by_path(&repo_b)
            .expect("find removed path"),
        None
    );
    assert_eq!(ids(&registry), vec![a.id, c.id]);
    assert!(matches!(
        registry.touch_repository(b.id),
        Err(RegistryError::RepositoryNotFound { id }) if id == b.id
    ));
    assert!(matches!(
        registry.set_repository_alias(b.id, Some("x")),
        Err(RegistryError::RepositoryNotFound { id }) if id == b.id
    ));

    let d = registry.add_repository(&repo_d).expect("add delta");
    assert!(
        d.id > c.id,
        "an id removed by remove_repository is never reused"
    );
    assert_eq!(
        ids(&registry),
        vec![d.id, a.id, c.id],
        "a new add counts as the latest activity"
    );
    assert_eq!(d.alias, None);
}

#[test]
fn duplicate_paths_are_rejected_and_add_or_get_returns_the_existing_record() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = db_path(&dir);
    let repo = repo_path(&dir, "duplicate");
    let other = repo_path(&dir, "other");

    let mut registry = Registry::open(&path).expect("open registry");
    let first = registry.add_repository(&repo).expect("add repository");
    registry
        .set_repository_alias(first.id, Some("Original"))
        .expect("set alias");
    let touched = registry
        .touch_repository(first.id)
        .expect("touch repository");

    let error = registry
        .add_repository(&repo)
        .expect_err("a duplicate path must be rejected");
    match error {
        RegistryError::DuplicatePath { existing_id } => assert_eq!(existing_id, first.id),
        other => panic!("unexpected error: {other:?}"),
    }

    let trailing = PathBuf::from(format!("{}{}", repo.display(), std::path::MAIN_SEPARATOR));
    assert_ne!(
        trailing.as_os_str(),
        repo.as_os_str(),
        "the raw spelling differs by a trailing separator even though Path equality ignores it"
    );
    let error = registry
        .add_repository(&trailing)
        .expect_err("a trailing separator is the same path");
    assert!(matches!(
        error,
        RegistryError::DuplicatePath { existing_id } if existing_id == first.id
    ));

    let after = registry
        .get_repository(first.id)
        .expect("get repository")
        .expect("record exists");
    assert_eq!(
        after, touched,
        "a rejected duplicate leaves alias, timestamp and order untouched"
    );
    assert_eq!(after.alias.as_deref(), Some("Original"));

    let existing = registry
        .add_or_get_repository(&trailing)
        .expect("get an existing repository");
    assert_eq!(
        existing, touched,
        "add_or_get returns the stored record without touching it"
    );
    assert_eq!(ids(&registry), vec![first.id]);

    let inserted = registry
        .add_or_get_repository(&other)
        .expect("insert a new repository");
    assert_eq!(
        inserted.id.as_i64(),
        first.id.as_i64() + 1,
        "a rejected duplicate must not consume an id"
    );
    assert_eq!(ids(&registry), vec![inserted.id, first.id]);
}

#[test]
fn invalid_database_and_repository_paths_are_rejected_with_typed_errors() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = db_path(&dir);
    assert!(matches!(
        Registry::open(""),
        Err(RegistryError::InvalidDatabasePath)
    ));

    let mut registry = Registry::open(&path).expect("open registry");
    assert!(matches!(
        registry.add_repository(Path::new("")),
        Err(RegistryError::InvalidPath)
    ));
    assert!(matches!(
        registry.add_repository(Path::new("bad\0path")),
        Err(RegistryError::InvalidPath)
    ));
    match registry.add_repository(Path::new("relative/repo")) {
        Err(RegistryError::PathNotAbsolute(rejected)) => {
            assert_eq!(rejected.as_path(), Path::new("relative/repo"));
        }
        other => panic!("unexpected result: {other:?}"),
    }
    assert!(matches!(
        registry.find_repository_by_path(Path::new("relative/repo")),
        Err(RegistryError::PathNotAbsolute(_))
    ));
    assert!(matches!(
        registry.backup_to(""),
        Err(RegistryError::InvalidDatabasePath)
    ));
    assert!(registry.list_repositories().expect("list").is_empty());
}

#[cfg(windows)]
#[test]
fn windows_path_comparison_is_case_and_separator_insensitive_but_preserves_spelling() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = db_path(&dir);
    let repo = repo_path(&dir, "Repo Alpha");
    let mut registry = Registry::open(&path).expect("open registry");
    let first = registry.add_repository(&repo).expect("add repository");

    let alternate = PathBuf::from(format!(
        "{}/REPO aLpHa/",
        dir.path().display().to_string().replace('\\', "/")
    ));
    assert_ne!(alternate, repo, "different spelling, same Windows path");
    match registry.add_repository(&alternate) {
        Err(RegistryError::DuplicatePath { existing_id }) => assert_eq!(existing_id, first.id),
        other => panic!("unexpected result: {other:?}"),
    }
    let found = registry
        .find_repository_by_path(&alternate)
        .expect("find by alternate spelling")
        .expect("the same repository is found");
    assert_eq!(found.id, first.id);
    assert_eq!(found.path, repo, "the first spelling is stored verbatim");

    let verbatim = PathBuf::from(format!(r"\\?\{}", repo.display()));
    let error = registry
        .add_repository(&verbatim)
        .expect_err("a verbatim drive prefix is the same path");
    assert!(matches!(
        error,
        RegistryError::DuplicatePath { existing_id } if existing_id == first.id
    ));
    assert_eq!(registry.list_repositories().expect("list").len(), 1);
}

#[cfg(not(windows))]
#[test]
fn unix_path_comparison_is_case_sensitive_and_folds_trailing_separators() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = db_path(&dir);
    let mut registry = Registry::open(&path).expect("open registry");
    let lower = repo_path(&dir, "repo");
    let upper = repo_path(&dir, "Repo");
    let a = registry
        .add_repository(&lower)
        .expect("add lower-case path");
    let b = registry
        .add_repository(&upper)
        .expect("add upper-case path");
    assert_ne!(a.id, b.id, "Unix comparisons are case-sensitive");
    assert_eq!(registry.list_repositories().expect("list").len(), 2);

    let trailing = PathBuf::from(format!("{}/", lower.display()));
    let error = registry
        .add_repository(&trailing)
        .expect_err("a trailing separator is the same path");
    assert!(matches!(
        error,
        RegistryError::DuplicatePath { existing_id } if existing_id == a.id
    ));
}

#[test]
fn canonical_spellings_of_an_existing_repository_share_one_registry_entry() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = db_path(&dir);
    let repo = repo_path(&dir, "Repo Alpha");
    fs::create_dir_all(&repo).expect("create repository directory");
    let canonical = fs::canonicalize(&repo).expect("canonicalize repository directory");
    let mut registry = Registry::open(&path).expect("open registry");
    let first = registry.add_repository(&repo).expect("add repository");

    let by_canonical = registry
        .add_or_get_repository(&canonical)
        .expect("find the repository by its canonical spelling");
    assert_eq!(by_canonical.id, first.id);
    assert_eq!(
        by_canonical.path, repo,
        "the originally registered spelling is still stored verbatim"
    );
    assert_eq!(registry.list_repositories().expect("list").len(), 1);
}

#[test]
fn unicode_paths_and_aliases_round_trip_verbatim() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = db_path(&dir);
    let repo = dir.path().join("工作区").join("café 🚀 — 项目");
    let alias = "项目 🚀 — naïve";

    let mut registry = Registry::open(&path).expect("open registry");
    let added = registry.add_repository(&repo).expect("add repository");
    assert_eq!(added.path, repo);
    assert_eq!(added.path.to_str(), repo.to_str());
    let named = registry
        .set_repository_alias(added.id, Some(alias))
        .expect("set alias");
    assert_eq!(named.alias.as_deref(), Some(alias));
    let touched = registry
        .touch_repository(added.id)
        .expect("touch repository");
    drop(registry);

    let reopened = Registry::open(&path).expect("reopen registry");
    let records = reopened.list_repositories().expect("list repositories");
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].id, added.id);
    assert_eq!(records[0].path, repo);
    assert_eq!(records[0].alias.as_deref(), Some(alias));
    assert_eq!(records[0].added_at, added.added_at);
    assert_eq!(records[0].last_opened_at, touched.last_opened_at);
    assert_eq!(
        reopened
            .find_repository_by_path(&repo)
            .expect("find by path")
            .expect("record exists")
            .id,
        added.id
    );
}

#[cfg(windows)]
#[test]
fn non_unicode_paths_are_rejected_instead_of_being_stored_lossily() {
    use std::ffi::OsString;
    use std::os::windows::ffi::{OsStrExt, OsStringExt};

    let dir = tempfile::tempdir().expect("tempdir");
    let path = db_path(&dir);
    let mut wide: Vec<u16> = dir.path().as_os_str().encode_wide().collect();
    wide.push(u16::from(b'\\'));
    wide.push(0xD800); // unpaired surrogate: valid UTF-16, not valid Unicode scalar text
    let bad = PathBuf::from(OsString::from_wide(&wide));
    assert!(bad.is_absolute());
    assert!(bad.to_str().is_none());

    let mut registry = Registry::open(&path).expect("open registry");
    match registry.add_repository(&bad) {
        Err(RegistryError::PathNotUnicode(rejected)) => assert_eq!(rejected, bad),
        other => panic!("unexpected result: {other:?}"),
    }
    assert!(matches!(
        registry.find_repository_by_path(&bad),
        Err(RegistryError::PathNotUnicode(_))
    ));
    assert!(
        registry.list_repositories().expect("list").is_empty(),
        "nothing is stored when the path cannot round-trip"
    );
    assert!(
        registry.add_repository(&repo_path(&dir, "仓库-📁")).is_ok(),
        "valid Unicode paths still work"
    );
}

#[cfg(unix)]
#[test]
fn non_unicode_paths_are_rejected_instead_of_being_stored_lossily() {
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;

    let dir = tempfile::tempdir().expect("tempdir");
    let path = db_path(&dir);
    let bad = dir
        .path()
        .join(OsString::from_vec(vec![b'b', b'a', b'd', 0xFF]));
    assert!(bad.is_absolute());
    assert!(bad.to_str().is_none());

    let mut registry = Registry::open(&path).expect("open registry");
    match registry.add_repository(&bad) {
        Err(RegistryError::PathNotUnicode(rejected)) => assert_eq!(rejected, bad),
        other => panic!("unexpected result: {other:?}"),
    }
    assert!(matches!(
        registry.find_repository_by_path(&bad),
        Err(RegistryError::PathNotUnicode(_))
    ));
    assert!(
        registry.list_repositories().expect("list").is_empty(),
        "nothing is stored when the path cannot round-trip"
    );
    assert!(
        registry.add_repository(&repo_path(&dir, "仓库-📁")).is_ok(),
        "valid Unicode paths still work"
    );
}

#[test]
fn preferences_can_be_set_updated_removed_and_batch_updated() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = db_path(&dir);
    let mut registry = Registry::open(&path).expect("open registry");

    assert_eq!(
        registry.get_preference("ui.theme").expect("get missing"),
        None
    );
    registry
        .set_preference("ui.theme", "light")
        .expect("set preference");
    assert_eq!(
        registry
            .get_preference("ui.theme")
            .expect("get preference")
            .as_deref(),
        Some("light")
    );
    registry
        .set_preference("ui.theme", "dark")
        .expect("update preference");
    assert_eq!(
        registry
            .get_preference("ui.theme")
            .expect("get preference")
            .as_deref(),
        Some("dark")
    );

    registry
        .set_preference("ui.theme", "")
        .expect("empty values are valid");
    assert_eq!(
        registry
            .get_preference("ui.theme")
            .expect("get preference")
            .as_deref(),
        Some(""),
        "an empty value is stored and is distinct from an absent key"
    );
    registry
        .set_preference("ui.theme", "dark")
        .expect("restore preference");
    registry
        .set_preference("ui.sidebar_width", "280")
        .expect("set preference");

    registry
        .set_preferences(&[
            ("ui.theme", "light"),
            ("ui.font", "mono"),
            ("ui.font", "mono-bold"),
        ])
        .expect("batch upsert");
    assert_eq!(
        registry
            .get_preference("ui.theme")
            .expect("get preference")
            .as_deref(),
        Some("light")
    );
    assert_eq!(
        registry
            .get_preference("ui.font")
            .expect("get preference")
            .as_deref(),
        Some("mono-bold"),
        "the last duplicate key in a batch wins"
    );
    assert_eq!(
        registry
            .get_preference("ui.sidebar_width")
            .expect("get preference")
            .as_deref(),
        Some("280")
    );

    let unicode_value = "  values with spaces & 中文 🚀 \n";
    registry
        .set_preference("ui.note", unicode_value)
        .expect("set Unicode value");
    assert_eq!(
        registry
            .get_preference("ui.note")
            .expect("get Unicode value")
            .as_deref(),
        Some(unicode_value),
        "preference values are stored verbatim"
    );

    assert!(registry.remove_preference("ui.theme").expect("remove"));
    assert!(
        !registry
            .remove_preference("ui.theme")
            .expect("remove again")
    );
    assert_eq!(registry.get_preference("ui.theme").expect("get"), None);

    assert!(matches!(
        registry.get_preference(""),
        Err(RegistryError::InvalidPreferenceKey)
    ));
    assert!(matches!(
        registry.set_preference("", "x"),
        Err(RegistryError::InvalidPreferenceKey)
    ));
    assert!(matches!(
        registry.set_preference("bad\0key", "x"),
        Err(RegistryError::InvalidPreferenceKey)
    ));
    assert!(matches!(
        registry.remove_preference("bad\0key"),
        Err(RegistryError::InvalidPreferenceKey)
    ));

    let before_invalid_batch = registry.get_preference("ui.font").expect("get preference");
    assert!(matches!(
        registry.set_preferences(&[("valid.key", "would-be-written"), ("", "rejected")]),
        Err(RegistryError::InvalidPreferenceKey)
    ));
    assert_eq!(
        registry.get_preference("valid.key").expect("get"),
        None,
        "keys are validated before the transaction writes anything"
    );
    assert_eq!(
        registry.get_preference("ui.font").expect("get preference"),
        before_invalid_batch
    );

    registry
        .set_preferences(&[])
        .expect("an empty batch is a no-op");
    drop(registry);

    let reopened = Registry::open(&path).expect("reopen registry");
    assert_eq!(
        reopened
            .get_preference("ui.font")
            .expect("get preference")
            .as_deref(),
        Some("mono-bold")
    );
    assert_eq!(
        reopened
            .get_preference("ui.note")
            .expect("get preference")
            .as_deref(),
        Some(unicode_value)
    );
}

#[test]
fn preference_batch_is_atomic_when_sqlite_rejects_a_write() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = db_path(&dir);
    {
        let mut registry = Registry::open(&path).expect("open registry");
        registry
            .set_preferences(&[("theme", "light"), ("keep", "original")])
            .expect("seed preferences");
    }
    {
        // A trigger installed through raw SQL gives the batch a deterministic failure halfway
        // through, which exercises the transaction boundary of the public API.
        let raw = raw_connection(&path);
        raw.execute_batch(
            "CREATE TRIGGER reject_boom BEFORE INSERT ON preferences \
                 WHEN NEW.key = 'boom' \
                 BEGIN SELECT RAISE(ABORT, 'boom rejected'); END;",
        )
        .expect("install test trigger");
    }

    let mut registry = Registry::open(&path).expect("reopen registry");
    let error = registry
        .set_preferences(&[
            ("theme", "dark"),
            ("new.key", "new value"),
            ("boom", "rejected"),
        ])
        .expect_err("the trigger must abort the batch");
    assert!(matches!(error, RegistryError::Sqlite(_)));

    assert_eq!(
        registry
            .get_preference("theme")
            .expect("get preference")
            .as_deref(),
        Some("light"),
        "the earlier update in the failed batch was rolled back"
    );
    assert_eq!(
        registry.get_preference("new.key").expect("get preference"),
        None,
        "the earlier insert in the failed batch was rolled back"
    );
    assert_eq!(
        registry.get_preference("boom").expect("get preference"),
        None
    );
    assert_eq!(
        registry
            .get_preference("keep")
            .expect("get preference")
            .as_deref(),
        Some("original")
    );

    registry
        .set_preference("theme", "solarized")
        .expect("the registry stays usable after a failed transaction");
    assert_eq!(
        registry
            .get_preference("theme")
            .expect("get preference")
            .as_deref(),
        Some("solarized")
    );
}

#[test]
fn failed_migration_rolls_back_partial_schema_and_can_be_retried() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = db_path(&dir);
    {
        // Migration 1 creates `repositories` before it creates `preferences`. Pre-creating a
        // conflicting `preferences` table makes the second statement fail after the first one
        // already ran, which proves the whole migration is one transaction.
        let raw = raw_connection(&path);
        raw.execute_batch(
            "CREATE TABLE preferences (legacy_id INTEGER PRIMARY KEY, legacy_value TEXT); \
             INSERT INTO preferences (legacy_id, legacy_value) VALUES (7, 'untouched');",
        )
        .expect("seed a conflicting preferences table");
    }

    match Registry::open(&path).expect_err("the conflicting table must fail the migration") {
        RegistryError::Migration { version, .. } => assert_eq!(version, 1),
        other => panic!("unexpected error: {other:?}"),
    }

    {
        let raw = raw_connection(&path);
        assert_eq!(
            user_version(&raw),
            0,
            "the version bump belongs to the failed transaction"
        );
        assert_eq!(
            user_tables(&raw),
            vec!["preferences"],
            "creating repositories must have been rolled back"
        );
        assert_eq!(
            table_columns(&raw, "preferences"),
            vec!["legacy_id", "legacy_value"],
            "the pre-existing table is untouched"
        );
        let legacy: String = raw
            .query_row(
                "SELECT legacy_value FROM preferences WHERE legacy_id = 7",
                [],
                |row| row.get(0),
            )
            .expect("read legacy row");
        assert_eq!(legacy, "untouched");
        raw.execute_batch("DROP TABLE preferences;")
            .expect("remove the conflicting table");
    }

    let mut registry = Registry::open(&path).expect("retry after fixing the conflict");
    assert_eq!(
        registry.schema_version().expect("schema version"),
        SCHEMA_VERSION
    );
    {
        let raw = raw_connection(&path);
        assert_eq!(user_tables(&raw), vec!["preferences", "repositories"]);
        assert_eq!(user_version(&raw), i64::from(SCHEMA_VERSION));
    }
    let repo = repo_path(&dir, "after-recovery");
    let record = registry.add_repository(&repo).expect("add repository");
    registry
        .set_preference("ui.theme", "dark")
        .expect("set preference");
    assert_eq!(registry.list_repositories().expect("list"), vec![record]);
    assert_eq!(
        registry
            .get_preference("ui.theme")
            .expect("get preference")
            .as_deref(),
        Some("dark")
    );
}

#[test]
fn a_newer_schema_version_is_rejected_without_modifying_the_database() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = db_path(&dir);
    drop(Registry::open(&path).expect("create registry"));
    {
        let raw = raw_connection(&path);
        raw.pragma_update(None, "user_version", 99_i64)
            .expect("simulate a newer build");
    }
    let bytes_before = fs::read(&path).expect("read database bytes");

    match Registry::open(&path).expect_err("a newer schema must be refused") {
        RegistryError::UnsupportedSchema { found, supported } => {
            assert_eq!(found, 99);
            assert_eq!(supported, SCHEMA_VERSION);
        }
        other => panic!("unexpected error: {other:?}"),
    }

    assert_eq!(
        fs::read(&path).expect("read database bytes"),
        bytes_before,
        "refusing a newer database must not change the file"
    );
}

#[test]
fn schema_has_no_secret_storage_surface() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = db_path(&dir);
    drop(Registry::open(&path).expect("open registry"));
    let raw = raw_connection(&path);

    assert_eq!(user_tables(&raw), vec!["preferences", "repositories"]);
    assert_eq!(
        table_columns(&raw, "repositories"),
        vec![
            "id",
            "path",
            "path_key",
            "alias",
            "added_at",
            "last_opened_at",
            "added_seq",
            "last_opened_seq"
        ]
    );
    assert_eq!(table_columns(&raw, "preferences"), vec!["key", "value"]);

    // The layer only persists registry metadata and plain string preferences. Secrets belong in
    // the OS keychain, never here; adding a credential-like column must be a deliberate,
    // security-reviewed schema change, so this test pins the current columns and names.
    let forbidden = [
        "token",
        "secret",
        "password",
        "credential",
        "private_key",
        "auth",
        "api_key",
        "cookie",
    ];
    for table in ["repositories", "preferences"] {
        for column in table_columns(&raw, table) {
            let name = column.to_ascii_lowercase();
            for needle in forbidden {
                assert!(
                    !name.contains(needle),
                    "unexpected secret-like column {table}.{column}"
                );
            }
        }
    }
}

#[test]
fn backup_is_a_consistent_snapshot_that_reopens_and_can_be_refreshed() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = db_path(&dir);
    let backup_path = dir
        .path()
        .join("backups")
        .join("snapshot")
        .join("registry.sqlite3");
    let repo_a = repo_path(&dir, "alpha");
    let repo_b = repo_path(&dir, "beta");

    let mut registry = Registry::open(&path).expect("open registry");
    let a = registry.add_repository(&repo_a).expect("add alpha");
    let b = registry.add_repository(&repo_b).expect("add beta");
    registry
        .set_repository_alias(a.id, Some("Alpha"))
        .expect("set alias");
    registry.touch_repository(a.id).expect("touch alpha");
    registry
        .set_preference("ui.theme", "dark")
        .expect("set preference");
    let expected = registry.list_repositories().expect("list repositories");
    let expected_theme = registry.get_preference("ui.theme").expect("get preference");

    registry
        .backup_to(&backup_path)
        .expect("backup to a new nested path");
    assert!(backup_path.is_file());
    assert!(
        matches!(
            registry.backup_to(&path),
            Err(RegistryError::BackupToSelf(_))
        ),
        "backing up onto the open database is refused"
    );
    assert!(matches!(
        registry.backup_to(""),
        Err(RegistryError::InvalidDatabasePath)
    ));

    // Mutate the live database after the snapshot: the backup must not follow those changes.
    registry.touch_repository(b.id).expect("touch beta");
    registry
        .set_repository_alias(a.id, Some("Changed after backup"))
        .expect("set alias");
    registry
        .set_preference("ui.theme", "light")
        .expect("set preference");

    let mut snapshot = Registry::open(&backup_path).expect("the backup opens as a registry");
    assert_eq!(
        snapshot.schema_version().expect("schema version"),
        SCHEMA_VERSION
    );
    assert_eq!(
        snapshot.list_repositories().expect("list repositories"),
        expected
    );
    assert_eq!(
        snapshot
            .get_repository(a.id)
            .expect("get repository")
            .expect("record exists")
            .alias
            .as_deref(),
        Some("Alpha")
    );
    assert_eq!(
        snapshot.get_preference("ui.theme").expect("get preference"),
        expected_theme
    );
    snapshot
        .set_preference("snapshot.note", "independent")
        .expect("write to the snapshot");
    assert_eq!(
        registry
            .get_preference("snapshot.note")
            .expect("get preference"),
        None,
        "the snapshot is a separate database"
    );
    drop(snapshot);

    // A second backup replaces the previous snapshot with the current state.
    registry
        .backup_to(&backup_path)
        .expect("backup over an existing snapshot");
    let refreshed = Registry::open(&backup_path).expect("the refreshed backup opens");
    assert_eq!(
        refreshed.list_repositories().expect("list repositories"),
        registry.list_repositories().expect("list repositories")
    );
    assert_eq!(
        refreshed
            .get_preference("ui.theme")
            .expect("get preference")
            .as_deref(),
        Some("light")
    );
    assert_eq!(
        refreshed
            .get_preference("snapshot.note")
            .expect("get preference"),
        None,
        "the refreshed backup replaces the destination content"
    );
    assert_eq!(
        registry
            .get_preference("ui.theme")
            .expect("get preference")
            .as_deref(),
        Some("light")
    );
}

#[test]
fn in_memory_registry_works_and_can_be_backed_up_to_a_file() {
    let dir = tempfile::tempdir().expect("tempdir");
    let backup_path = dir.path().join("memory-backup.sqlite3");
    let repo = repo_path(&dir, "memory-repo");

    let mut registry = Registry::open_in_memory().expect("open in-memory registry");
    assert_eq!(
        registry.schema_version().expect("schema version"),
        SCHEMA_VERSION
    );
    let record = registry.add_repository(&repo).expect("add repository");
    registry
        .set_preference("ui.theme", "dark")
        .expect("set preference");
    registry
        .backup_to(&backup_path)
        .expect("backup an in-memory registry");

    let backup = Registry::open(&backup_path).expect("open the backup");
    assert_eq!(
        backup.list_repositories().expect("list repositories"),
        vec![record]
    );
    assert_eq!(
        backup
            .get_preference("ui.theme")
            .expect("get preference")
            .as_deref(),
        Some("dark")
    );
    assert!(
        !dir.path().join("registry.sqlite3").exists(),
        "open_in_memory must not create a database file"
    );
}

#[test]
fn restore_from_replaces_live_registry_with_a_snapshot_and_stays_usable() {
    let dir = tempfile::tempdir().expect("tempdir");
    let live_path = db_path(&dir);
    let backup_path = dir.path().join("backups").join("registry.sqlite3");
    let repo_a = repo_path(&dir, "alpha");
    let repo_b = repo_path(&dir, "beta");

    let mut registry = Registry::open(&live_path).expect("open live registry");
    let a = registry.add_repository(&repo_a).expect("add alpha");
    registry
        .set_repository_alias(a.id, Some("Before backup"))
        .expect("set alias");
    registry.touch_repository(a.id).expect("touch alpha");
    registry
        .set_preference("ui.theme", "dark")
        .expect("set preference");
    registry.backup_to(&backup_path).expect("write snapshot");
    let expected_records = registry.list_repositories().expect("snapshot records");

    let b = registry.add_repository(&repo_b).expect("add beta");
    registry
        .set_repository_alias(a.id, Some("After backup"))
        .expect("change alias");
    registry
        .set_preference("ui.theme", "light")
        .expect("change theme");
    registry
        .set_preference("extra.after_backup", "remove-me")
        .expect("add preference");
    registry.touch_repository(b.id).expect("touch beta");
    assert_eq!(
        registry.list_repositories().expect("mutated records").len(),
        2
    );

    registry
        .restore_from(&backup_path)
        .expect("restore the snapshot into the live registry");

    assert_eq!(
        registry.schema_version().expect("schema version"),
        SCHEMA_VERSION
    );
    assert_eq!(
        registry.list_repositories().expect("restored records"),
        expected_records
    );
    assert_eq!(
        registry
            .get_repository(a.id)
            .expect("get alpha")
            .expect("alpha exists")
            .alias
            .as_deref(),
        Some("Before backup")
    );
    assert_eq!(
        registry
            .get_preference("ui.theme")
            .expect("get theme")
            .as_deref(),
        Some("dark")
    );
    assert_eq!(
        registry
            .get_preference("extra.after_backup")
            .expect("get removed preference"),
        None
    );
    assert!(matches!(
        registry.restore_from(&live_path),
        Err(RegistryError::RestoreFromSelf(_))
    ));
    assert!(matches!(
        registry.restore_from(""),
        Err(RegistryError::InvalidDatabasePath)
    ));

    // The restored live handle must still support ordinary writes.
    registry
        .set_preference("after.restore", "works")
        .expect("write after restore");
    assert_eq!(
        registry
            .get_preference("after.restore")
            .expect("read after restore")
            .as_deref(),
        Some("works")
    );
}

#[test]
fn restore_from_rejects_invalid_snapshots_without_touching_live_state() {
    let dir = tempfile::tempdir().expect("tempdir");
    let live_path = db_path(&dir);
    let future_path = dir.path().join("future.sqlite3");
    let malformed_path = dir.path().join("not-a-database.sqlite3");
    let missing_tables_path = dir.path().join("missing-tables.sqlite3");

    let mut registry = Registry::open(&live_path).expect("open live registry");
    let record = registry
        .add_repository(&repo_path(&dir, "alpha"))
        .expect("add alpha");
    registry
        .set_repository_alias(record.id, Some("Live record"))
        .expect("set alias");
    registry
        .set_preference("ui.theme", "dark")
        .expect("set preference");
    let expected_records = registry.list_repositories().expect("baseline records");

    registry
        .backup_to(&future_path)
        .expect("create a valid snapshot to mutate");
    {
        let connection = raw_connection(&future_path);
        connection
            .pragma_update(None, "user_version", 99_i64)
            .expect("mark snapshot as a future schema");
    }
    assert!(matches!(
        registry.restore_from(&future_path),
        Err(RegistryError::UnsupportedSchema {
            found: 99,
            supported
        }) if supported == SCHEMA_VERSION
    ));

    fs::write(&malformed_path, "not a SQLite database").expect("write malformed snapshot");
    assert!(matches!(
        registry.restore_from(&malformed_path),
        Err(RegistryError::Sqlite(_))
    ));

    {
        let connection = raw_connection(&missing_tables_path);
        connection
            .pragma_update(None, "user_version", 1_i64)
            .expect("claim current schema without tables");
    }
    assert!(matches!(
        registry.restore_from(&missing_tables_path),
        Err(RegistryError::Sqlite(_))
    ));

    assert_eq!(
        registry
            .list_repositories()
            .expect("live records after failures"),
        expected_records
    );
    assert_eq!(
        registry
            .get_repository(record.id)
            .expect("get live record")
            .expect("live record remains")
            .alias
            .as_deref(),
        Some("Live record")
    );
    assert_eq!(
        registry
            .get_preference("ui.theme")
            .expect("get live preference")
            .as_deref(),
        Some("dark")
    );
}
