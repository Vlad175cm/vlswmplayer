use crate::zen::Source;
use serde_json::Value;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};

pub const TTL: Duration = Duration::from_secs(24 * 60 * 60);
const STALE_RETRY_TTL: Duration = Duration::from_secs(5 * 60);

pub fn default_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("XDG_CACHE_HOME").filter(|v| !v.is_empty()) {
        return PathBuf::from(dir).join("vlswmplayer/zen");
    }
    if let Some(home) = std::env::var_os("HOME").filter(|v| !v.is_empty()) {
        return PathBuf::from(home).join(".cache/vlswmplayer/zen");
    }
    PathBuf::from("/tmp/vlswmplayer/zen")
}

struct MemoryEntry {
    body: String,
    expires: Instant,
}

type Key = (PathBuf, Source, String);

fn memory() -> &'static Mutex<HashMap<Key, MemoryEntry>> {
    static MEMORY: OnceLock<Mutex<HashMap<Key, MemoryEntry>>> = OnceLock::new();
    MEMORY.get_or_init(|| Mutex::new(HashMap::new()))
}

fn sanitize(id: &str) -> String {
    id.chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
                ch
            } else {
                '_'
            }
        })
        .collect()
}

pub fn entry_path(dir: &Path, source: Source, id: &str) -> PathBuf {
    dir.join(format!("{}-{}.json", source.key(), sanitize(id)))
}

fn remaining_ttl(modified: SystemTime, now: SystemTime) -> Option<Duration> {
    match now.duration_since(modified) {
        Ok(age) if age < TTL => Some(TTL - age),
        Ok(_) => None,
        Err(_) => Some(TTL),
    }
}

fn is_valid_body(body: &str) -> bool {
    match serde_json::from_str::<Value>(body) {
        Ok(Value::Object(object)) => object.get("collection").is_some_and(Value::is_array),
        _ => false,
    }
}

/// Returns the body and how much of its 24h TTL is still left (`None` = stale).
fn disk_entry(path: &Path) -> Option<(String, Option<Duration>)> {
    let meta = std::fs::metadata(path).ok()?;
    let modified = meta.modified().ok()?;
    let remaining = remaining_ttl(modified, SystemTime::now());
    let body = std::fs::read_to_string(path).ok()?;
    if !is_valid_body(&body) {
        return None;
    }
    Some((body, remaining))
}

fn remember(key: Key, body: &str, ttl: Duration) {
    let expires = Instant::now()
        .checked_add(ttl)
        .unwrap_or_else(Instant::now);
    memory().lock().unwrap().insert(
        key,
        MemoryEntry {
            body: body.to_owned(),
            expires,
        },
    );
}

#[cfg(test)]
fn memory_remaining_at(dir: &Path, source: Source, id: &str) -> Option<Duration> {
    let key: Key = (dir.to_path_buf(), source, id.to_owned());
    memory()
        .lock()
        .unwrap()
        .get(&key)
        .and_then(|entry| entry.expires.checked_duration_since(Instant::now()))
}

#[cfg(test)]
fn forget_memory_at(dir: &Path, source: Source, id: &str) {
    let key: Key = (dir.to_path_buf(), source, id.to_owned());
    memory().lock().unwrap().remove(&key);
}

pub fn get_or_fetch(
    source: Source,
    id: &str,
    fetch: impl FnOnce() -> Result<String, String>,
) -> Result<String, String> {
    get_or_fetch_at(&default_dir(), source, id, fetch)
}

pub fn get_or_fetch_at(
    dir: &Path,
    source: Source,
    id: &str,
    fetch: impl FnOnce() -> Result<String, String>,
) -> Result<String, String> {
    let key: Key = (dir.to_path_buf(), source, id.to_owned());
    let cached = {
        let guard = memory().lock().unwrap();
        let now = Instant::now();
        guard
            .get(&key)
            .filter(|entry| now < entry.expires)
            .map(|entry| entry.body.clone())
    };
    if let Some(body) = cached {
        return Ok(body);
    }

    let path = entry_path(dir, source, id);
    let stale = if let Some((body, remaining)) = disk_entry(&path) {
        if let Some(ttl) = remaining {
            remember(key, &body, ttl);
            return Ok(body);
        }
        Some(body)
    } else {
        None
    };

    let fetched = match fetch() {
        Ok(body) if is_valid_body(&body) => Ok(body),
        Ok(_) => Err("invalid json".to_owned()),
        Err(error) => Err(error),
    };
    match fetched {
        Ok(body) => {
            remember(key, &body, TTL);
            if let Some(parent) = path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let _ = std::fs::write(&path, &body);
            Ok(body)
        }
        Err(error) => match stale {
            Some(body) => {
                remember(key, &body, STALE_RETRY_TTL);
                Ok(body)
            }
            None => Err(error),
        },
    }
}

pub fn clear() -> std::io::Result<usize> {
    clear_at(&default_dir())
}

pub fn clear_at(dir: &Path) -> std::io::Result<usize> {
    memory()
        .lock()
        .unwrap()
        .retain(|(path, _, _), _| path.as_path() != dir);
    if !dir.is_dir() {
        return Ok(0);
    }
    let mut removed = 0;
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        if entry.path().is_file() {
            let _ = std::fs::remove_file(entry.path());
            removed += 1;
        }
    }
    Ok(removed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    fn age_file(path: &Path, age: Duration) {
        let file = std::fs::File::options().write(true).open(path).unwrap();
        file.set_modified(SystemTime::now() - age).unwrap();
    }

    const BODY: &str = r#"{"collection":[{"id":1}]}"#;

    #[test]
    fn stores_in_memory_and_on_disk() {
        let dir = tempfile::tempdir().unwrap();
        let calls = Arc::new(AtomicUsize::new(0));
        let first = get_or_fetch_at(dir.path(), Source::Related, "123", || {
            calls.fetch_add(1, Ordering::Relaxed);
            Ok(BODY.to_owned())
        })
        .unwrap();
        assert_eq!(first, BODY);
        assert_eq!(
            std::fs::read_to_string(entry_path(dir.path(), Source::Related, "123")).unwrap(),
            BODY
        );

        let second = get_or_fetch_at(dir.path(), Source::Related, "123", || {
            calls.fetch_add(1, Ordering::Relaxed);
            Ok(r#"{"collection":[{"id":2}]}"#.to_owned())
        })
        .unwrap();
        assert_eq!(second, BODY);
        assert_eq!(calls.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn reads_fresh_disk_entry_without_network() {
        let dir = tempfile::tempdir().unwrap();
        let path = entry_path(dir.path(), Source::Likes, "42");
        std::fs::write(&path, BODY).unwrap();
        let body = get_or_fetch_at(dir.path(), Source::Likes, "42", || {
            Err("offline".to_owned())
        })
        .unwrap();
        assert_eq!(body, BODY);
    }

    #[test]
    fn memory_keeps_remaining_ttl_from_disk_mtime() {
        let dir = tempfile::tempdir().unwrap();
        let path = entry_path(dir.path(), Source::Tracks, "aged");
        std::fs::write(&path, BODY).unwrap();
        age_file(&path, TTL - Duration::from_secs(60 * 60));

        let body = get_or_fetch_at(dir.path(), Source::Tracks, "aged", || {
            Err("offline".to_owned())
        })
        .unwrap();
        assert_eq!(body, BODY);

        let remaining = memory_remaining_at(dir.path(), Source::Tracks, "aged").unwrap();
        assert!(remaining <= Duration::from_secs(60 * 61));
        assert!(remaining > Duration::from_secs(60 * 55));
    }

    #[test]
    fn falls_back_to_stale_cache_on_network_error() {
        let dir = tempfile::tempdir().unwrap();
        let path = entry_path(dir.path(), Source::Tracks, "77");
        let stale_body = r#"{"collection":[{"stale":true}]}"#;
        std::fs::write(&path, stale_body).unwrap();
        age_file(&path, TTL + Duration::from_secs(60));
        let calls = Arc::new(AtomicUsize::new(0));

        let body = get_or_fetch_at(dir.path(), Source::Tracks, "77", || {
            calls.fetch_add(1, Ordering::Relaxed);
            Err("offline".to_owned())
        })
        .unwrap();
        assert_eq!(body, stale_body);
        assert_eq!(calls.load(Ordering::Relaxed), 1);
        let remaining = memory_remaining_at(dir.path(), Source::Tracks, "77").unwrap();
        assert!(remaining <= Duration::from_secs(5 * 60 + 1));
        assert!(remaining > Duration::from_secs(4 * 60));

        let second = get_or_fetch_at(dir.path(), Source::Tracks, "77", || {
            calls.fetch_add(1, Ordering::Relaxed);
            Ok(BODY.to_owned())
        })
        .unwrap();
        assert_eq!(second, stale_body);
        assert_eq!(calls.load(Ordering::Relaxed), 1);

        forget_memory_at(dir.path(), Source::Tracks, "77");
        let fresh = get_or_fetch_at(dir.path(), Source::Tracks, "77", || {
            Ok(BODY.to_owned())
        })
        .unwrap();
        assert_eq!(fresh, BODY);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), BODY);
    }

    #[test]
    fn does_not_cache_invalid_json() {
        let dir = tempfile::tempdir().unwrap();
        for (index, bad) in ["<html>oops</html>", "{}", r#"{"errors":[{"error":"bad"}]}"#]
            .into_iter()
            .enumerate()
        {
            let id = format!("bad{index}");
            let err = get_or_fetch_at(dir.path(), Source::Related, &id, || {
                Ok(bad.to_owned())
            })
            .unwrap_err();
            assert!(err.contains("invalid json"));
            assert!(!entry_path(dir.path(), Source::Related, &id).exists());
            assert!(memory_remaining_at(dir.path(), Source::Related, &id).is_none());
        }

        let stale_path = entry_path(dir.path(), Source::Likes, "stale");
        let stale_body = r#"{"collection":[{"stale":true}]}"#;
        std::fs::write(&stale_path, stale_body).unwrap();
        age_file(&stale_path, TTL + Duration::from_secs(60));
        let body = get_or_fetch_at(dir.path(), Source::Likes, "stale", || {
            Ok("<html>oops</html>".to_owned())
        })
        .unwrap();
        assert_eq!(body, stale_body);
    }

    #[test]
    fn clears_files_and_memory() {
        let dir = tempfile::tempdir().unwrap();
        for (source, id) in [(Source::Related, "1"), (Source::Likes, "2")] {
            get_or_fetch_at(dir.path(), source, id, || Ok(BODY.to_owned())).unwrap();
        }
        assert_eq!(clear_at(dir.path()).unwrap(), 2);
        assert!(!entry_path(dir.path(), Source::Related, "1").exists());

        let body = get_or_fetch_at(dir.path(), Source::Related, "1", || {
            Ok(r#"{"collection":[{"after":"clear"}]}"#.to_owned())
        })
        .unwrap();
        assert_eq!(body, r#"{"collection":[{"after":"clear"}]}"#);
    }

    #[test]
    fn path_has_source_and_safe_id() {
        let path = entry_path(Path::new("/tmp/zen"), Source::Likes, "../42");
        assert_eq!(path.file_name().unwrap().to_str().unwrap(), "likes-___42.json");
    }
}
