//! Deleted profiles, kept seven days. Only the files carrying the account are
//! archived — the rest of a Chromium profile is cache, rebuilt on next launch.

use super::profile;
use crate::engine::BrowserEngine;
use crate::store;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

pub const RETENTION_DAYS: u64 = 7;
const RETENTION_SECS: u64 = RETENTION_DAYS * 24 * 60 * 60;
const MAX_RESTORE_ENTRY_BYTES: u64 = 1024 * 1024 * 1024;
const MAX_RESTORE_TOTAL_BYTES: u64 = 4 * 1024 * 1024 * 1024;

fn sealed_entry_name(engine: BrowserEngine) -> &'static str {
    match engine {
        BrowserEngine::ShardX => "sealed.data",
        BrowserEngine::Chromix => "sealed.chromix.data",
        BrowserEngine::Chrome => "sealed.chrome.data",
    }
}

fn udd_prefix(engine: BrowserEngine) -> &'static str {
    match engine {
        BrowserEngine::ShardX => "user-data/",
        BrowserEngine::Chromix => "user-data-chromix/",
        BrowserEngine::Chrome => "user-data-chrome/",
    }
}

const KEEP: &[&str] = &[
    ".chromix-migrated.json",
    "Local State",
    "Default/Cookies",
    "Default/Network/Cookies",
    "Default/Network/Cookies-journal",
    "Default/Login Data",
    "Default/Login Data For Account",
    "Default/Web Data",
    "Default/Preferences",
    "Default/Secure Preferences",
    "Default/History",
    "Default/Bookmarks",
    "Default/Favicons",
    "Default/Sessions",
    "Default/Session Storage",
    "Default/Local Storage",
    "Default/IndexedDB",
    "Default/Local Extension Settings",
    "Default/Extension State",
    // The rest of an extension's state, as pack.rs keeps it: a restored profile
    // does not reinstall its extensions, so nothing would rebuild these.
    "Default/Sync Extension Settings",
    "Default/Extension Rules",
    "Default/Extension Scripts",
    "Default/DNR Extension Rules",
    // Files of the profile's own Web Store extensions: their records come back in Secure Preferences.
    "Default/Extensions",
];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TrashEntry {
    pub id: String,
    pub name: String,
    pub folder: String,
    /// Unix seconds.
    pub deleted_at: u64,
    /// Unix seconds; `purge_expired` removes anything past it.
    pub expires_at: u64,
    pub size_bytes: u64,
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn paths_for(id: &str) -> Result<(PathBuf, PathBuf)> {
    store::validate_profile_id(id)?;
    let dir = store::trash_dir()?;
    Ok((dir.join(format!("{id}.zip")), dir.join(format!("{id}.json"))))
}

/// Archive the profile, then delete the original. The archive holds the
/// profile JSON verbatim plus the kept user-data files under `user-data*/`.
pub(in crate::space) fn move_to_trash(id: &str) -> Result<TrashEntry> {
    let stored = profile::load_raw(id)?;
    let (zip_path, meta_path) = paths_for(id)?;
    let tmp_zip = zip_path.with_extension("zip.tmp");
    let _ = fs::remove_file(&tmp_zip);

    let write_res = (|| -> Result<()> {
        let file = fs::File::create(&tmp_zip).with_context(|| format!("create {}", tmp_zip.display()))?;
        let mut zip = zip::ZipWriter::new(file);
        let opts = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);

        zip.start_file("profile.json", opts)?;
        zip.write_all(serde_json::to_string_pretty(&stored)?.as_bytes())?;

        // A protected profile's data is its sealed archive(s); failing to archive them must abort before delete.
        for engine in BrowserEngine::ALL {
            let sealed = super::protect::data_path_for(id, engine)?;
            if sealed.is_file() {
                add_file(&mut zip, &sealed, sealed_entry_name(engine), opts, true)?;
            }
            let udd = store::user_data_dir_path_for(id, engine)?;
            if udd.exists() {
                let prefix = udd_prefix(engine);
                for rel in KEEP {
                    let src = udd.join(rel);
                    if src.is_dir() {
                        add_dir(&mut zip, &src, &format!("{prefix}{rel}"), opts)?;
                    } else if src.is_file() {
                        add_file(&mut zip, &src, &format!("{prefix}{rel}"), opts, false)?;
                    }
                }
            }
        }
        let finished = zip.finish()?;
        finished.sync_all()?;
        Ok(())
    })();
    if let Err(e) = write_res {
        let _ = fs::remove_file(&tmp_zip);
        return Err(e);
    }
    fs::rename(&tmp_zip, &zip_path)
        .with_context(|| format!("finalize trash archive {}", zip_path.display()))?;

    let name = stored
        .config
        .get("name")
        .and_then(|v| v.as_str())
        .unwrap_or("(unnamed)")
        .to_string();
    let deleted_at = now();
    let entry = TrashEntry {
        id: id.to_string(),
        name,
        folder: stored.meta.folder.clone(),
        deleted_at,
        expires_at: deleted_at + RETENTION_SECS,
        size_bytes: fs::metadata(&zip_path).map(|m| m.len()).unwrap_or(0),
    };
    fs::write(&meta_path, serde_json::to_string_pretty(&entry)?)?;

    profile::delete(id)?;
    Ok(entry)
}

fn add_file<W: Write + std::io::Seek>(
    zip: &mut zip::ZipWriter<W>,
    src: &Path,
    name: &str,
    opts: zip::write::SimpleFileOptions,
    required: bool,
) -> Result<()> {
    let mut f = match fs::File::open(src) {
        Ok(f) => f,
        Err(_) if !required => return Ok(()),
        Err(e) => return Err(e).with_context(|| format!("open {}", src.display())),
    };
    zip.start_file(name, opts)?;
    let mut buf = [0u8; 64 * 1024];
    loop {
        match f.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => zip
                .write_all(&buf[..n])
                .with_context(|| format!("write {} to trash archive", src.display()))?,
            Err(_) if !required => break,
            Err(e) => return Err(e).with_context(|| format!("archive {}", src.display())),
        }
    }
    Ok(())
}

fn add_dir<W: Write + std::io::Seek>(
    zip: &mut zip::ZipWriter<W>,
    src: &Path,
    prefix: &str,
    opts: zip::write::SimpleFileOptions,
) -> Result<()> {
    let Ok(rd) = fs::read_dir(src) else { return Ok(()) };
    for entry in rd.flatten() {
        if store::is_os_litter(&entry.file_name()) {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        let child = format!("{prefix}/{name}");
        match entry.file_type() {
            Ok(t) if t.is_dir() => add_dir(zip, &entry.path(), &child, opts)?,
            Ok(_) => add_file(zip, &entry.path(), &child, opts, false)?,
            Err(_) => {}
        }
    }
    Ok(())
}

pub(in crate::space) fn list() -> Result<Vec<TrashEntry>> {
    let dir = store::trash_dir()?;
    let mut out = Vec::new();
    for entry in fs::read_dir(&dir)? {
        let entry = entry?;
        let path = entry.path();
        if store::is_os_litter(&entry.file_name()) || path.extension().and_then(|s| s.to_str()) != Some("json") {
            continue;
        }
        let Ok(body) = fs::read_to_string(&path) else { continue };
        if let Ok(e) = serde_json::from_str::<TrashEntry>(&body) {
            out.push(e);
        }
    }
    out.sort_by(|a, b| b.deleted_at.cmp(&a.deleted_at));
    Ok(out)
}

/// Unpack back into place. The profile keeps its old id, so anything that
/// referenced it — a script, a bookmark folder — still points at it.
pub(in crate::space) fn restore(id: &str) -> Result<profile::ProfileMeta> {
    let (zip_path, meta_path) = paths_for(id)?;
    let file = fs::File::open(&zip_path).with_context(|| format!("open {}", zip_path.display()))?;
    let mut zip = zip::ZipArchive::new(file)?;

    let mut stored: Option<profile::StoredProfile> = {
        let mut f = zip
            .by_name("profile.json")
            .context("archive has no profile.json")?;
        let mut buf = Vec::new();
        std::io::Read::by_ref(&mut f)
            .take(1024 * 1024)
            .read_to_end(&mut buf)?;
        Some(serde_json::from_slice(&buf)?)
    };
    let mut total_restored = 0u64;
    for i in 0..zip.len() {
        let mut f = zip.by_index(i)?;
        let Some(rel) = f.enclosed_name() else { continue };
        let rel_str = rel.to_string_lossy().replace('\\', "/");
        if f.is_dir() || rel_str == "profile.json" {
            continue;
        }
        let out_path = if let Some(engine) = BrowserEngine::ALL
            .iter()
            .copied()
            .find(|&e| rel_str == sealed_entry_name(e))
        {
            super::protect::data_path_for(id, engine)?
        } else if let Some((engine, sub)) = BrowserEngine::ALL
            .iter()
            .copied()
            .find_map(|e| rel_str.strip_prefix(udd_prefix(e)).map(|sub| (e, sub)))
        {
            store::user_data_dir_for(id, engine)?.join(sub)
        } else {
            continue;
        };
        if let Some(parent) = out_path.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut out_file = fs::File::create(&out_path)?;
        let copied = std::io::copy(
            &mut std::io::Read::by_ref(&mut f).take(MAX_RESTORE_ENTRY_BYTES + 1),
            &mut out_file,
        )?;
        if copied > MAX_RESTORE_ENTRY_BYTES {
            anyhow::bail!("trash entry {rel_str} exceeds maximum restore size");
        }
        total_restored = total_restored.saturating_add(copied);
        if total_restored > MAX_RESTORE_TOTAL_BYTES {
            anyhow::bail!("trash archive exceeds maximum restore size");
        }
    }
    let mut stored = stored.take().context("archive has no profile.json")?;
    // save_raw would mint a new id for an empty one; the archive always has it.
    profile::save_raw(&mut stored)?;

    let _ = fs::remove_file(&zip_path);
    let _ = fs::remove_file(&meta_path);

    Ok(profile::ProfileMeta {
        id: stored.meta.id.clone(),
        name: stored
            .config
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or("(unnamed)")
            .to_string(),
        notes: stored
            .config
            .get("notes")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
        proxy_id: stored.meta.proxy_id.clone(),
        last_launched_at: stored.meta.last_launched_at.clone(),
        created_at: stored.meta.created_at.clone(),
        pinned: stored.meta.pinned,
        folder: stored.meta.folder.clone(),
        total_runtime_ms: stored.meta.total_runtime_ms,
        color: stored.meta.color.clone(),
        extensions: stored.meta.extensions.clone(),
        mobile: profile::claims_mobile(&stored.config),
        android_media: stored.meta.android_media,
        origin: profile::Origin::Personal,
        rights: None,
        open_on: None,
        tags: None,
        sync: None,
        protected: stored.meta.lock.is_some(),
    })
}

/// Delete one archive for good.
pub(in crate::space) fn purge(id: &str) -> Result<()> {
    let (zip_path, meta_path) = paths_for(id)?;
    let _ = fs::remove_file(zip_path);
    let _ = fs::remove_file(meta_path);
    Ok(())
}

/// Drop everything past its seven days; returns how many went. Run at startup.
pub(in crate::space) fn purge_expired() -> Result<usize> {
    let now = now();
    let mut n = 0;
    for e in list()? {
        if e.expires_at <= now {
            purge(&e.id)?;
            n += 1;
        }
    }
    Ok(n)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn move_to_trash_and_restore_preserves_all_engine_data_and_session_files() {
        let _root = store::test_root("trash-all-engines");
        let id = "1b4e28ba-2fa1-41d2-883f-0016d3cca427";
        let mut p = profile::StoredProfile::default();
        p.meta.id = id.into();
        p.config.insert("name".into(), serde_json::json!("MultiEngine"));
        profile::write_raw(&p).unwrap();

        for (eng, marker) in [
            (BrowserEngine::ShardX, b"sx".as_slice()),
            (BrowserEngine::Chromix, b"cx".as_slice()),
            (BrowserEngine::Chrome, b"gc".as_slice()),
        ] {
            let udd = store::user_data_dir_for(id, eng).unwrap();
            fs::create_dir_all(udd.join("Default/Network")).unwrap();
            fs::create_dir_all(udd.join("Default/Sessions")).unwrap();
            fs::create_dir_all(udd.join("Default/Session Storage")).unwrap();
            fs::write(udd.join("Default/Network/Cookies"), marker).unwrap();
            fs::write(udd.join("Default/Network/Cookies-journal"), marker).unwrap();
            fs::write(udd.join("Default/Sessions/Session_1"), marker).unwrap();
            fs::write(udd.join("Default/Session Storage/000003.log"), marker).unwrap();
        }

        move_to_trash(id).unwrap();
        for eng in BrowserEngine::ALL {
            assert!(!store::user_data_dir_for(id, eng).unwrap().exists());
        }

        restore(id).unwrap();
        for (eng, marker) in [
            (BrowserEngine::ShardX, b"sx".as_slice()),
            (BrowserEngine::Chromix, b"cx".as_slice()),
            (BrowserEngine::Chrome, b"gc".as_slice()),
        ] {
            let udd = store::user_data_dir_for(id, eng).unwrap();
            assert_eq!(fs::read(udd.join("Default/Network/Cookies")).unwrap(), marker);
            assert_eq!(fs::read(udd.join("Default/Network/Cookies-journal")).unwrap(), marker);
            assert_eq!(fs::read(udd.join("Default/Sessions/Session_1")).unwrap(), marker);
            assert_eq!(fs::read(udd.join("Default/Session Storage/000003.log")).unwrap(), marker);
        }
    }

    #[test]
    fn move_to_trash_and_restore_preserves_all_engine_sealed_archives() {
        let _root = store::test_root("trash-all-sealed");
        let id = "6fa459ea-ee8a-4ca4-894e-db77e160355e";
        let mut p = profile::StoredProfile::default();
        p.meta.id = id.into();
        p.config.insert("name".into(), serde_json::json!("ProtectedMulti"));
        profile::write_raw(&p).unwrap();

        for eng in BrowserEngine::ALL {
            let udd = store::user_data_dir_for(id, eng).unwrap();
            fs::create_dir_all(udd.join("Default")).unwrap();
            fs::write(udd.join("Default/Cookies"), b"cookie").unwrap();
        }
        super::super::protect::protect(id, "long enough").unwrap();

        move_to_trash(id).unwrap();
        for eng in BrowserEngine::ALL {
            assert!(!super::super::protect::data_path_for(id, eng).unwrap().exists());
        }

        restore(id).unwrap();
        for eng in BrowserEngine::ALL {
            assert!(super::super::protect::data_path_for(id, eng).unwrap().is_file());
        }
    }
}
