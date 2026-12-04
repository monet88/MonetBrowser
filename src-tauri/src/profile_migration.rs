//! Verified-copy migration from legacy Chromium 158 to Chromix (Chromium 157).
//!
//! Never opens or mutates original `user-data/<id>` or `protected/<id>.data`.
//! All conversion and SQLite schema/integrity verification happen in a
//! `<chromix_udd>.migrating` staging directory, which is atomically promoted (or
//! sealed to `protected/<id>.chromix.data`) only after every check passes.

use crate::engine::BrowserEngine;
use crate::space::local::{cookies, protect, seal};
use crate::store;
use anyhow::{anyhow, bail, Context, Result};
use rusqlite::{Connection, OpenFlags};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

pub const RECEIPT_FILE: &str = ".chromix-migrated.json";
const LEGACY_VERSION: &str = "158.0.8127.36";

/// Maximum Chromium 157 Cookies SQLite schema version (`cookies.rs` v24).
const CHROMIX_COOKIES_MAX_SCHEMA: i64 = 24;

/// Transient browser files/caches never copied during migration.
const SKIP: &[&str] = &[
    "Cache",
    "Code Cache",
    "GPUCache",
    "GrShaderCache",
    "GraphiteDawnCache",
    "ShaderCache",
    "GPUPersistentCache",
    "DawnGraphiteCache",
    "DawnWebGPUCache",
    "Crashpad",
    "WidevineCdm",
    "BrowserMetrics",
    "BrowserMetrics-spare.pma",
    "SingletonLock",
    "SingletonSocket",
    "SingletonCookie",
    "lockfile",
    "DevToolsActivePort",
    "fingerprint.json",
];

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MigrationReceipt {
    pub from_engine: String,
    pub to_engine: String,
    pub from_version: String,
    pub to_version: String,
    pub migrated_at: u64,
    pub normalized_dbs: Vec<String>,
    pub cookies_reimported: bool,
}

fn in_flight() -> &'static Mutex<HashSet<String>> {
    static LOCK: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(HashSet::new()))
}

struct ProfileClaim(String);

impl ProfileClaim {
    fn acquire(id: &str) -> Result<Self> {
        let mut g = in_flight().lock().unwrap_or_else(|e| e.into_inner());
        if !g.insert(id.to_string()) {
            bail!("profile {id} is already being migrated to Chromix");
        }
        Ok(Self(id.to_string()))
    }
}

impl Drop for ProfileClaim {
    fn drop(&mut self) {
        let mut g = in_flight().lock().unwrap_or_else(|e| e.into_inner());
        g.remove(&self.0);
    }
}

struct StagingGuard<'a> {
    path: &'a Path,
    armed: bool,
}

impl<'a> StagingGuard<'a> {
    fn new(path: &'a Path) -> Self {
        Self { path, armed: true }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for StagingGuard<'_> {
    fn drop(&mut self) {
        if self.armed && self.path.exists() {
            let _ = fs::remove_dir_all(self.path);
        }
    }
}

fn is_dir_empty(dir: &Path) -> Result<bool> {
    match fs::read_dir(dir) {
        Ok(mut rd) => Ok(rd.next().is_none()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(true),
        Err(e) => Err(e).with_context(|| format!("read {}", dir.display())),
    }
}

fn staging_dir_for(id: &str) -> Result<PathBuf> {
    Ok(store::user_data_root_for(BrowserEngine::Chromix)?.join(format!("{id}.migrating")))
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Ensures Chromix browser data exists for `id` when legacy Chromium 158 data exists and
/// Chromix data does not yet exist. Safe no-op for fresh profiles or profiles
/// already migrated/initialized on Chromix.
pub fn ensure_chromix_migrated(id: &str, password: Option<&str>) -> Result<()> {
    store::validate_profile_id(id)?;
    if crate::migrate::in_progress() {
        bail!("{}", crate::launch::LOCKED);
    }
    let _claim = ProfileClaim::acquire(id)?;
    let tracker = crate::process::Tracker::shared();
    if tracker.is_running(id) || tracker.is_sealing(id) || crate::launch::any_engine_lock_is_live(id) {
        bail!("close profile {id} before migrating its browser data to Chromix");
    }

    let is_protected = protect::is_protected(id)?;
    if is_protected {
        migrate_protected(id, password)
    } else {
        migrate_unprotected(id)
    }
}

fn migrate_unprotected(id: &str) -> Result<()> {
    let chromix_udd = store::user_data_dir_for(id, BrowserEngine::Chromix)?;
    if chromix_udd.exists() && !is_dir_empty(&chromix_udd)? {
        return Ok(());
    }
    let legacy_udd = store::legacy_user_data_dir(id)?;
    if !legacy_udd.exists() || is_dir_empty(&legacy_udd)? {
        return Ok(());
    }

    let staging = staging_dir_for(id)?;
    let mut guard = StagingGuard::new(&staging);
    migrate_staging_dir(&legacy_udd, &staging)?;

    // Empty `user-data-chromix/<id>` left by an earlier aborted pre-launch check can be replaced atomically.
    if chromix_udd.exists() && is_dir_empty(&chromix_udd)? {
        fs::remove_dir(&chromix_udd)
            .with_context(|| format!("remove empty {}", chromix_udd.display()))?;
    }
    fs::rename(&staging, &chromix_udd)
        .with_context(|| format!("promote Chromix data to {}", chromix_udd.display()))?;
    guard.disarm();
    Ok(())
}

fn migrate_protected(id: &str, password: Option<&str>) -> Result<()> {
    let chromix_sealed = protect::data_path_for(id, BrowserEngine::Chromix)?;
    let chromix_udd = store::user_data_dir_for(id, BrowserEngine::Chromix)?;
    if chromix_sealed.exists() || (chromix_udd.exists() && !is_dir_empty(&chromix_udd)?) {
        return Ok(());
    }

    let legacy_sealed = protect::legacy_data_path(id)?;
    let legacy_udd = store::legacy_user_data_dir(id)?;
    let has_plain_legacy = legacy_udd.exists() && !is_dir_empty(&legacy_udd)?;
    if !legacy_sealed.is_file() && !has_plain_legacy {
        return Ok(());
    }

    let pw = password.ok_or_else(|| anyhow!(protect::PASSWORD_REQUIRED))?;
    let (_, key) = protect::unlock(id, pw)?;

    let staging = staging_dir_for(id)?;
    if staging.exists() {
        fs::remove_dir_all(&staging).with_context(|| format!("clean {}", staging.display()))?;
    }
    let mut guard = StagingGuard::new(&staging);
    fs::create_dir_all(&staging).with_context(|| format!("create {}", staging.display()))?;

    if has_plain_legacy {
        copy_udd_filtered(&legacy_udd, &staging)?;
    } else {
        seal::open_dir(&legacy_sealed, &staging, id, &key)
            .context("unseal legacy browser data into Chromix staging")?;
    }

    normalize_and_verify_staging(&staging)?;
    seal::seal_dir(&staging, &chromix_sealed, id, &key)
        .context("seal converted Chromix browser data")?;
    fs::remove_dir_all(&staging)
        .with_context(|| format!("wipe unsealed staging {}", staging.display()))?;
    guard.disarm();
    Ok(())
}

/// Copies a legacy `user-data` directory into `staging_chromix_udd`, converts
/// SQLite stores for Chromium 158 -> 157 compatibility, verifies integrity, and
/// writes `.chromix-migrated.json`. Cleans up `staging_chromix_udd` on failure.
pub fn migrate_staging_dir(legacy_udd: &Path, staging_chromix_udd: &Path) -> Result<()> {
    if !legacy_udd.is_dir() {
        bail!("source legacy browser data directory does not exist: {}", legacy_udd.display());
    }
    if staging_chromix_udd.exists() {
        fs::remove_dir_all(staging_chromix_udd)
            .with_context(|| format!("clean {}", staging_chromix_udd.display()))?;
    }
    let mut guard = StagingGuard::new(staging_chromix_udd);
    fs::create_dir_all(staging_chromix_udd)
        .with_context(|| format!("create {}", staging_chromix_udd.display()))?;

    copy_udd_filtered(legacy_udd, staging_chromix_udd)?;
    normalize_and_verify_staging(staging_chromix_udd)?;

    guard.disarm();
    Ok(())
}

fn copy_udd_filtered(src: &Path, dst: &Path) -> Result<()> {
    for entry in fs::read_dir(src).with_context(|| format!("read {}", src.display()))? {
        let entry = entry?;
        let name = entry.file_name();
        if store::is_os_litter(&name) || SKIP.iter().any(|s| name == *s) {
            continue;
        }
        let from = entry.path();
        let meta = fs::symlink_metadata(&from)?;
        if meta.file_type().is_symlink() {
            continue;
        }
        let to = dst.join(&name);
        if meta.is_dir() {
            fs::create_dir_all(&to)?;
            copy_udd_filtered(&from, &to)?;
        } else if meta.is_file() {
            fs::copy(&from, &to)
                .with_context(|| format!("copy {} -> {}", from.display(), to.display()))?;
        }
    }
    Ok(())
}

fn normalize_and_verify_staging(staging: &Path) -> Result<()> {
    check_v20_abe(staging)?;

    let mut normalized_dbs = Vec::new();
    let mut cookies_reimported = false;

    for rel in ["Default/Cookies", "Default/Network/Cookies"] {
        let db_path = staging.join(rel);
        if db_path.is_file() {
            if normalize_cookies_db(staging, &db_path, rel)? {
                cookies_reimported = true;
            }
            normalized_dbs.push(rel.to_string());
        }
    }

    for (rel, table_probe) in [
        (
            "Default/Login Data",
            Some("SELECT origin_url, username_value, password_value FROM logins LIMIT 1"),
        ),
        (
            "Default/Login Data For Account",
            Some("SELECT origin_url, username_value, password_value FROM logins LIMIT 1"),
        ),
        ("Default/Web Data", Some("SELECT count(*) FROM sqlite_master")),
        ("Default/History", Some("SELECT count(*) FROM urls")),
    ] {
        let db_path = staging.join(rel);
        if db_path.is_file() {
            normalize_generic_db(&db_path, rel, table_probe)?;
            normalized_dbs.push(rel.to_string());
        }
    }

    // Re-seal macOS v11 saved passwords to v10 so Chromix (--use-mock-keychain) reads them.
    if has_v11_logins(staging)? {
        let logins = cookies::export_logins(staging)
            .context("export v11 saved passwords for Chromix re-encryption")?;
        cookies::reseal_logins(staging, &logins)
            .context("re-encrypt saved passwords as v10 for Chromix")?;
    }

    let receipt = MigrationReceipt {
        from_engine: "legacy-158".to_string(),
        to_engine: "chromix".to_string(),
        from_version: LEGACY_VERSION.to_string(),
        to_version: crate::runtime::CHROMIX_VERSION.to_string(),
        migrated_at: now_secs(),
        normalized_dbs,
        cookies_reimported,
    };
    let receipt_path = staging.join(RECEIPT_FILE);
    fs::write(&receipt_path, serde_json::to_vec_pretty(&receipt)?)
        .with_context(|| format!("write {}", receipt_path.display()))?;
    Ok(())
}

fn check_v20_abe(udd: &Path) -> Result<()> {
    for rel in ["Default/Cookies", "Default/Network/Cookies"] {
        let db = udd.join(rel);
        if db.is_file() && db_has_blob_prefix(&db, "cookies", "encrypted_value", b"v20")? {
            bail!("{} ({rel})", cookies::V20_ABE_ERROR);
        }
    }
    for rel in ["Default/Login Data", "Default/Login Data For Account"] {
        let db = udd.join(rel);
        if db.is_file() && db_has_blob_prefix(&db, "logins", "password_value", b"v20")? {
            bail!(
                "cannot migrate saved passwords encrypted with Chrome v20 App-Bound Encryption (ABE) in {rel}"
            );
        }
    }
    let ls_path = udd.join("Local State");
    if ls_path.is_file() {
        if let Ok(text) = fs::read_to_string(&ls_path) {
            if let Ok(json) = serde_json::from_str::<serde_json::Value>(&text) {
                let has_abe_key = json
                    .pointer("/os_crypt/app_bound_encrypted_key")
                    .and_then(|v| v.as_str())
                    .is_some_and(|s| !s.is_empty());
                let has_dpapi_key = json
                    .pointer("/os_crypt/encrypted_key")
                    .and_then(|v| v.as_str())
                    .is_some_and(|s| !s.is_empty());
                if has_abe_key && !has_dpapi_key {
                    bail!(
                        "cannot migrate Local State protected only by Chrome v20 App-Bound Encryption (ABE)"
                    );
                }
            }
        }
    }
    Ok(())
}

fn has_v11_logins(udd: &Path) -> Result<bool> {
    for rel in ["Default/Login Data", "Default/Login Data For Account"] {
        let db = udd.join(rel);
        if db.is_file() && db_has_blob_prefix(&db, "logins", "password_value", b"v11")? {
            return Ok(true);
        }
    }
    Ok(false)
}

fn conn_has_blob_prefix(
    conn: &Connection,
    table: &str,
    col: &str,
    prefix: &[u8],
) -> Result<bool> {
    if !table_exists(conn, table)? {
        return Ok(false);
    }
    let len = prefix.len() as i64;
    let sql = format!(
        "SELECT 1 FROM {table} WHERE {col} IS NOT NULL AND substr({col}, 1, ?1) = ?2 LIMIT 1"
    );
    let found: Option<i64> = conn
        .query_row(&sql, rusqlite::params![len, prefix], |r| r.get(0))
        .optional()?;
    Ok(found.is_some())
}

fn db_has_blob_prefix(db: &Path, table: &str, col: &str, prefix: &[u8]) -> Result<bool> {
    let conn = Connection::open_with_flags(db, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .with_context(|| format!("open {}", db.display()))?;
    conn_has_blob_prefix(&conn, table, col, prefix)
}

fn table_exists(conn: &Connection, name: &str) -> Result<bool> {
    let count: i64 = conn.query_row(
        "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name=?1",
        [name],
        |r| r.get(0),
    )?;
    Ok(count > 0)
}

fn verify_integrity(conn: &Connection, rel: &str) -> Result<()> {
    let _ = conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);");
    let mut stmt = conn
        .prepare("PRAGMA integrity_check;")
        .with_context(|| format!("SQLite integrity check prepare failed for {rel}"))?;
    let msgs: Vec<String> = stmt
        .query_map([], |r| r.get::<_, String>(0))
        .with_context(|| format!("SQLite integrity check failed for {rel}"))?
        .collect::<std::result::Result<Vec<_>, _>>()
        .with_context(|| format!("SQLite integrity check failed for {rel}"))?;
    if msgs != ["ok"] {
        bail!("SQLite integrity check failed for {rel}: {}", msgs.join("; "));
    }
    Ok(())
}

fn remove_db_and_sidecars(db_path: &Path) -> Result<()> {
    match fs::remove_file(db_path) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e).with_context(|| format!("remove {}", db_path.display())),
    }
    for suffix in ["-wal", "-shm", "-journal"] {
        let side = PathBuf::from(format!("{}{suffix}", db_path.display()));
        let _ = fs::remove_file(side);
    }
    Ok(())
}

fn normalize_cookies_db(staging: &Path, db_path: &Path, rel: &str) -> Result<bool> {
    let conn = Connection::open(db_path).with_context(|| format!("open {rel}"))?;
    verify_integrity(&conn, rel)?;

    if !table_exists(&conn, "cookies")? {
        bail!("{rel} is missing the cookies table");
    }
    let has_v11 = conn_has_blob_prefix(&conn, "cookies", "encrypted_value", b"v11")?;

    let direct_ok = (|| -> Result<bool> {
        conn.query_row(
            "SELECT host_key, name, value, encrypted_value, path, expires_utc, \
             is_secure, is_httponly, has_expires, samesite FROM cookies LIMIT 1",
            [],
            |_| Ok(()),
        )
        .optional()
        .with_context(|| format!("{rel} cookies schema is unreadable"))?;

        if !table_exists(&conn, "meta")? {
            return Ok(false);
        }
        let ver = match read_meta_i64(&conn, "version")? {
            Some(v) => v,
            None => {
                conn.execute(
                    "INSERT OR IGNORE INTO meta (key, value) VALUES ('version', ?1)",
                    [CHROMIX_COOKIES_MAX_SCHEMA.to_string()],
                )?;
                CHROMIX_COOKIES_MAX_SCHEMA
            }
        };
        if ver > CHROMIX_COOKIES_MAX_SCHEMA {
            return Ok(false);
        }
        if read_meta_i64(&conn, "last_compatible_version")?.is_none() {
            conn.execute(
                "INSERT OR IGNORE INTO meta (key, value) VALUES ('last_compatible_version', ?1)",
                [CHROMIX_COOKIES_MAX_SCHEMA.to_string()],
            )?;
        }
        clamp_meta_last_compatible(&conn, Some(CHROMIX_COOKIES_MAX_SCHEMA))?;
        Ok(true)
    })();

    let should_reimport = match direct_ok {
        Ok(true) if !has_v11 => return Ok(false),
        Ok(true) => true,  // v11 -> v10 re-encryption needed
        Ok(false) => true, // version > 24 or missing meta: rebuild cleanly as v24
        Err(_) => true,
    };
    drop(conn);

    if should_reimport {
        // Export logically from this exact cookie DB before replacing only it.
        let exported = cookies::export_db(db_path, staging)
            .with_context(|| format!("logical cookie export fallback failed for {rel}"))?;
        remove_db_and_sidecars(db_path)?;
        cookies::import_db(db_path, staging, &exported)
            .with_context(|| format!("logical cookie re-import fallback failed for {rel}"))?;
        let check = Connection::open(db_path).with_context(|| format!("verify rebuilt {rel}"))?;
        verify_integrity(&check, rel)?;
        return Ok(true);
    }

    Ok(false)
}

fn normalize_generic_db(db_path: &Path, rel: &str, table_probe: Option<&str>) -> Result<()> {
    let conn = Connection::open(db_path).with_context(|| format!("open {rel}"))?;
    verify_integrity(&conn, rel)?;

    if let Some(sql) = table_probe {
        conn.prepare(sql)
            .and_then(|mut s| s.query([]).map(|_| ()))
            .with_context(|| format!("schema verification failed for {rel}"))?;
    }

    if table_exists(&conn, "meta")? {
        clamp_meta_last_compatible(&conn, None)?;
    }
    Ok(())
}

fn read_meta_i64(conn: &Connection, key: &str) -> Result<Option<i64>> {
    let raw: Option<String> = conn
        .query_row("SELECT value FROM meta WHERE key = ?1", [key], |r| r.get(0))
        .optional()?;
    Ok(raw.and_then(|s| s.trim().parse::<i64>().ok()))
}

fn clamp_meta_last_compatible(conn: &Connection, max_cap: Option<i64>) -> Result<()> {
    let Some(lcv) = read_meta_i64(conn, "last_compatible_version")? else {
        return Ok(());
    };
    let ver = read_meta_i64(conn, "version")?.unwrap_or(lcv);
    let target = match max_cap {
        Some(cap) => lcv.min(cap),
        None => {
            // Clamp down so Chromium 157's kCurrentVersionNumber never treats a 158 bump as incompatible.
            let downgraded = ver.saturating_sub(5).max(1);
            lcv.min(downgraded)
        }
    };
    if target < lcv {
        conn.execute(
            "UPDATE meta SET value = ?1 WHERE key = 'last_compatible_version'",
            [target.to_string()],
        )?;
    }
    Ok(())
}

use rusqlite::OptionalExtension as _;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::space::local::cookies::Cookie;
    use crate::space::local::profile::{self, StoredProfile};

    fn make_profile(id: &str) {
        let mut p = StoredProfile::default();
        p.meta.id = id.to_string();
        p.config.insert("name".into(), serde_json::json!(format!("Profile {id}")));
        profile::write_raw(&p).unwrap();
    }

    fn seed_sqlite_with_meta(path: &Path, ddl: &str, version: i64, lcv: i64) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let conn = Connection::open(path).unwrap();
        conn.execute_batch(ddl).unwrap();
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS meta (key LONGVARCHAR NOT NULL UNIQUE PRIMARY KEY, value LONGVARCHAR);",
        )
        .unwrap();
        conn.execute(
            "INSERT OR REPLACE INTO meta (key, value) VALUES ('version', ?1)",
            [version.to_string()],
        )
        .unwrap();
        conn.execute(
            "INSERT OR REPLACE INTO meta (key, value) VALUES ('last_compatible_version', ?1)",
            [lcv.to_string()],
        )
        .unwrap();
    }

    fn seed_legacy_udd(udd: &Path) {
        fs::create_dir_all(udd.join("Default/Local Storage/leveldb")).unwrap();
        fs::create_dir_all(udd.join("Default/IndexedDB/https_example.com_0.indexeddb.leveldb")).unwrap();
        fs::create_dir_all(udd.join("Default/Extensions/ext1/1.0")).unwrap();
        fs::write(udd.join("Default/Preferences"), br#"{"profile":{"name":"sx"}}"#).unwrap();
        fs::write(udd.join("Default/Secure Preferences"), br#"{"protection":{"macs":{}}}"#).unwrap();
        fs::write(udd.join("Default/Local Storage/leveldb/000003.log"), b"ls-data").unwrap();
        fs::write(
            udd.join("Default/IndexedDB/https_example.com_0.indexeddb.leveldb/000001.ldb"),
            b"idb-data",
        )
        .unwrap();
        fs::write(udd.join("Default/Extensions/ext1/1.0/manifest.json"), b"{}").unwrap();
        fs::create_dir_all(udd.join("Default/Cache/Cache_Data")).unwrap();
        fs::write(udd.join("Default/Cache/Cache_Data/c0"), b"drop-me").unwrap();

        cookies::import(
            udd,
            &[Cookie {
                domain: ".example.com".into(),
                name: "sid".into(),
                value: "secret-cookie".into(),
                path: "/".into(),
                expires: Some(4_000_000_000.0),
                secure: true,
                http_only: true,
                same_site: Some("Lax".into()),
            }],
        )
        .unwrap();
        // Simulate 158 bumping last_compatible_version on Cookies, Login Data, Web Data, History.
        let cconn = Connection::open(udd.join("Default/Cookies")).unwrap();
        cconn
            .execute("UPDATE meta SET value = '24' WHERE key = 'last_compatible_version'", [])
            .unwrap();
        seed_sqlite_with_meta(
            &udd.join("Default/Login Data"),
            "CREATE TABLE logins (id INTEGER PRIMARY KEY, origin_url TEXT, username_value TEXT, password_value BLOB);\
             INSERT INTO logins (id, origin_url, username_value, password_value) VALUES (1, 'https://example.com', 'alice', X'763130');",
            42,
            42,
        );
        seed_sqlite_with_meta(
            &udd.join("Default/Web Data"),
            "CREATE TABLE autofill (name TEXT, value TEXT); INSERT INTO autofill VALUES ('email', 'a@b.c');",
            135,
            135,
        );
        seed_sqlite_with_meta(
            &udd.join("Default/History"),
            "CREATE TABLE urls (id INTEGER PRIMARY KEY, url TEXT); INSERT INTO urls VALUES (1, 'https://example.com/');",
            70,
            70,
        );
    }

    #[test]
    fn unprotected_verified_copy_preserves_data_clamps_meta_and_leaves_legacy_intact() {
        let _serial = crate::migrate::serial();
        let _root = store::test_root("mig-unprotected");
        let id = "1b4e28ba-2fa1-41d2-883f-0016d3cca427";
        make_profile(id);
        let legacy_udd = store::legacy_user_data_dir(id).unwrap();
        seed_legacy_udd(&legacy_udd);
        let profile_before = fs::read_to_string(store::profiles_dir().unwrap().join(format!("{id}.json"))).unwrap();

        ensure_chromix_migrated(id, None).unwrap();

        let chromix_udd = store::user_data_dir_for(id, BrowserEngine::Chromix).unwrap();
        assert!(chromix_udd.is_dir());
        assert!(!staging_dir_for(id).unwrap().exists());
        assert!(chromix_udd.join(RECEIPT_FILE).is_file());
        // Original legacy and Profile JSON untouched.
        assert!(legacy_udd.join("Default/Cookies").is_file());
        assert_eq!(
            fs::read_to_string(store::profiles_dir().unwrap().join(format!("{id}.json"))).unwrap(),
            profile_before
        );
        assert!(!profile_before.contains("chromix-migrated"));

        // Cookies, Local Storage, IndexedDB, Preferences, Extensions preserved.
        let got_cookies = cookies::export(&chromix_udd).unwrap();
        assert_eq!(got_cookies.len(), 1);
        assert_eq!(got_cookies[0].value, "secret-cookie");
        assert_eq!(
            fs::read(chromix_udd.join("Default/Local Storage/leveldb/000003.log")).unwrap(),
            b"ls-data"
        );
        assert_eq!(
            fs::read(chromix_udd.join("Default/IndexedDB/https_example.com_0.indexeddb.leveldb/000001.ldb"))
                .unwrap(),
            b"idb-data"
        );
        assert_eq!(
            fs::read(chromix_udd.join("Default/Preferences")).unwrap(),
            br#"{"profile":{"name":"sx"}}"#
        );
        assert!(chromix_udd.join("Default/Extensions/ext1/1.0/manifest.json").is_file());

        // last_compatible_version clamped in History/Web Data/Login Data.
        let hconn = Connection::open(chromix_udd.join("Default/History")).unwrap();
        assert!(read_meta_i64(&hconn, "last_compatible_version").unwrap().unwrap() < 70);

        // Idempotent second call.
        fs::write(chromix_udd.join("Default/marker"), b"keep").unwrap();
        ensure_chromix_migrated(id, None).unwrap();
        assert_eq!(fs::read(chromix_udd.join("Default/marker")).unwrap(), b"keep");
    }

    #[test]
    fn protected_profile_migrates_to_sealed_chromix_archive_without_plaintext_leak() {
        let _serial = crate::migrate::serial();
        let _root = store::test_root("mig-protected");
        let id = "6fa459ea-ee8a-4ca4-894e-db77e160355e";
        make_profile(id);
        let legacy_udd = store::legacy_user_data_dir(id).unwrap();
        seed_legacy_udd(&legacy_udd);
        protect::protect(id, "eight-plus-chars").unwrap();
        assert!(!legacy_udd.exists());

        // Missing password refuses.
        assert!(ensure_chromix_migrated(id, None).is_err());

        ensure_chromix_migrated(id, Some("eight-plus-chars")).unwrap();
        assert!(!staging_dir_for(id).unwrap().exists());
        assert!(!store::user_data_dir_for(id, BrowserEngine::Chromix).unwrap().exists());
        assert!(!legacy_udd.exists());
        assert!(protect::legacy_data_path(id).unwrap().is_file());
        assert!(protect::data_path_for(id, BrowserEngine::Chromix).unwrap().is_file());

        let (_, key) = protect::unlock(id, "eight-plus-chars").unwrap();
        let opened = protect::open_data_for(id, &key, BrowserEngine::Chromix).unwrap();
        assert!(opened.join(RECEIPT_FILE).is_file());
        assert_eq!(cookies::export(&opened).unwrap()[0].value, "secret-cookie");
        protect::seal_data_for(id, &key, BrowserEngine::Chromix).unwrap();
    }

    #[test]
    fn cookies_v25_schema_downgrade_falls_back_to_logical_reimport() {
        let _serial = crate::migrate::serial();
        let _root = store::test_root("mig-cookies-fallback");
        let id = "9a7b3c1d-5e2f-4a6b-8c9d-0e1f2a3b4c5d";
        make_profile(id);
        let legacy_udd = store::legacy_user_data_dir(id).unwrap();
        seed_legacy_udd(&legacy_udd);
        // Bump Cookies schema version to 25 (incompatible with 157's v24) -> triggers logical re-import fallback.
        let conn = Connection::open(legacy_udd.join("Default/Cookies")).unwrap();
        conn.execute("UPDATE meta SET value = '25' WHERE key = 'version'", []).unwrap();
        conn.execute("UPDATE meta SET value = '25' WHERE key = 'last_compatible_version'", [])
            .unwrap();
        drop(conn);

        ensure_chromix_migrated(id, None).unwrap();
        let chromix_udd = store::user_data_dir_for(id, BrowserEngine::Chromix).unwrap();
        let receipt: MigrationReceipt =
            serde_json::from_slice(&fs::read(chromix_udd.join(RECEIPT_FILE)).unwrap()).unwrap();
        assert!(receipt.cookies_reimported);
        let new_conn = Connection::open(chromix_udd.join("Default/Cookies")).unwrap();
        assert_eq!(read_meta_i64(&new_conn, "version").unwrap(), Some(24));
        assert_eq!(cookies::export(&chromix_udd).unwrap()[0].value, "secret-cookie");
    }

    #[test]
    fn v20_abe_is_explicitly_detected_and_leaves_legacy_intact() {
        let _serial = crate::migrate::serial();
        let _root = store::test_root("mig-v20-abe");
        let id = "2b4e28ba-2fa1-41d2-883f-0016d3cca427";
        make_profile(id);
        let legacy_udd = store::legacy_user_data_dir(id).unwrap();
        seed_legacy_udd(&legacy_udd);
        let conn = Connection::open(legacy_udd.join("Default/Cookies")).unwrap();
        conn.execute("UPDATE cookies SET encrypted_value = X'763230deadbeef'", []).unwrap();
        drop(conn);

        let err = ensure_chromix_migrated(id, None).unwrap_err().to_string();
        assert!(err.contains("v20"), "{err}");
        assert!(!staging_dir_for(id).unwrap().exists());
        assert!(!store::user_data_dir_for(id, BrowserEngine::Chromix).unwrap().exists());
        assert!(legacy_udd.join("Default/Cookies").is_file());
    }

    #[test]
    fn corrupt_sqlite_store_fails_cleanly_and_cleans_staging() {
        let _serial = crate::migrate::serial();
        let _root = store::test_root("mig-corrupt");
        let id = "3b4e28ba-2fa1-41d2-883f-0016d3cca427";
        make_profile(id);
        let legacy_udd = store::legacy_user_data_dir(id).unwrap();
        seed_legacy_udd(&legacy_udd);
        fs::write(legacy_udd.join("Default/History"), b"not a sqlite database").unwrap();

        let err = ensure_chromix_migrated(id, None).unwrap_err().to_string();
        assert!(
            err.contains("History") || err.contains("SQLite") || err.contains("database"),
            "{err}"
        );
        assert!(!staging_dir_for(id).unwrap().exists());
        assert!(!store::user_data_dir_for(id, BrowserEngine::Chromix).unwrap().exists());
        assert!(legacy_udd.join("Default/Cookies").is_file());
    }

    #[test]
    fn migrate_staging_dir_converts_directory_and_cleans_up_on_error() {
        let _root = store::test_root("mig-staging-direct");
        let base = _root.path.join("direct");
        let src = base.join("src-udd");
        let dst = base.join("staging-udd");
        seed_legacy_udd(&src);

        migrate_staging_dir(&src, &dst).unwrap();
        assert!(dst.join(RECEIPT_FILE).is_file());
        assert!(!dst.join("Default/Cache").exists());
        assert_eq!(cookies::export(&dst).unwrap()[0].value, "secret-cookie");

        // Error path removes staging directory completely.
        fs::write(src.join("Default/Web Data"), b"corrupt-sqlite").unwrap();
        let bad_dst = base.join("bad-staging");
        assert!(migrate_staging_dir(&src, &bad_dst).is_err());
        assert!(!bad_dst.exists());
    }

    #[test]
    fn network_cookies_v25_fallback_preserves_network_db_when_stale_default_cookies_also_exists() {
        let _serial = crate::migrate::serial();
        let _root = store::test_root("mig-network-cookies");
        let id = "4b4e28ba-2fa1-41d2-883f-0016d3cca427";
        make_profile(id);
        let legacy_udd = store::legacy_user_data_dir(id).unwrap();
        seed_legacy_udd(&legacy_udd);

        // Create an active v25 Default/Network/Cookies beside the older Default/Cookies.
        let net_db = legacy_udd.join("Default/Network/Cookies");
        cookies::import_db(
            &net_db,
            &legacy_udd,
            &[Cookie {
                domain: ".net.example".into(),
                name: "net_sid".into(),
                value: "net-secret".into(),
                path: "/".into(),
                expires: Some(4_000_000_000.0),
                secure: true,
                http_only: true,
                same_site: Some("Lax".into()),
            }],
        )
        .unwrap();
        let conn = Connection::open(&net_db).unwrap();
        conn.execute("UPDATE meta SET value = '25' WHERE key = 'version'", []).unwrap();
        conn.execute("UPDATE meta SET value = '25' WHERE key = 'last_compatible_version'", [])
            .unwrap();
        drop(conn);

        // Also omit version/lcv on Default/Cookies to ensure meta gets backfilled cleanly.
        let legacy_conn = Connection::open(legacy_udd.join("Default/Cookies")).unwrap();
        legacy_conn.execute("DELETE FROM meta", []).unwrap();
        drop(legacy_conn);

        ensure_chromix_migrated(id, None).unwrap();

        let chromix_udd = store::user_data_dir_for(id, BrowserEngine::Chromix).unwrap();
        let migrated_net = chromix_udd.join("Default/Network/Cookies");
        assert!(migrated_net.is_file(), "Default/Network/Cookies must not be deleted");
        let net_cookies = cookies::export_db(&migrated_net, &chromix_udd).unwrap();
        assert_eq!(net_cookies.len(), 1);
        assert_eq!(net_cookies[0].value, "net-secret");
        let net_conn = Connection::open(&migrated_net).unwrap();
        assert_eq!(read_meta_i64(&net_conn, "version").unwrap(), Some(24));
        assert_eq!(read_meta_i64(&net_conn, "last_compatible_version").unwrap(), Some(24));

        // Stale Default/Cookies keeps its own cookie and has backfilled meta.
        let legacy_cookies = cookies::export_db(&chromix_udd.join("Default/Cookies"), &chromix_udd).unwrap();
        assert_eq!(legacy_cookies.len(), 1);
        assert_eq!(legacy_cookies[0].value, "secret-cookie");
        let legacy_conn = Connection::open(chromix_udd.join("Default/Cookies")).unwrap();
        assert_eq!(read_meta_i64(&legacy_conn, "version").unwrap(), Some(24));
        assert_eq!(read_meta_i64(&legacy_conn, "last_compatible_version").unwrap(), Some(24));
    }

    #[test]
    fn db_has_blob_prefix_tolerates_null_values() {
        let _root = store::test_root("mig-null-blob");
        let db = _root.path.join("nulls.sqlite");
        let conn = Connection::open(&db).unwrap();
        conn.execute_batch("CREATE TABLE cookies (encrypted_value BLOB);").unwrap();
        conn.execute("INSERT INTO cookies (encrypted_value) VALUES (NULL)", []).unwrap();
        conn.execute("INSERT INTO cookies (encrypted_value) VALUES (?1)", [b"v10abc".as_slice()]).unwrap();
        assert!(!conn_has_blob_prefix(&conn, "cookies", "encrypted_value", b"v20").unwrap());
        assert!(conn_has_blob_prefix(&conn, "cookies", "encrypted_value", b"v10").unwrap());
    }
}
