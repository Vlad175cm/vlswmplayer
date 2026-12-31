use serde_json::{json, Value};
use std::path::{Path, PathBuf};

pub const TRACK_LIMIT: usize = 100;
pub const ARTIST_LIMIT: usize = 10;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Recent {
    pub tracks: Vec<String>,
    pub artists: Vec<String>,
}

fn path_in(file: &str) -> PathBuf {
    if let Some(dir) = std::env::var_os("XDG_DATA_HOME").filter(|v| !v.is_empty()) {
        return PathBuf::from(dir).join("vlswmplayer").join(file);
    }
    if let Some(home) = std::env::var_os("HOME").filter(|v| !v.is_empty()) {
        return PathBuf::from(home)
            .join(".local/share/vlswmplayer")
            .join(file);
    }
    PathBuf::from("/tmp/vlswmplayer").join(file)
}

pub fn default_path() -> PathBuf {
    path_in("zen_recent.json")
}

pub fn legacy_path() -> PathBuf {
    path_in("zen_history.json")
}

/// Removes the old 1000-track history file on startup.
pub fn remove_legacy() {
    remove_legacy_at(&legacy_path());
}

pub fn remove_legacy_at(path: &Path) {
    let _ = std::fs::remove_file(path);
}

fn trim_list(list: &mut Vec<String>, limit: usize) {
    if list.len() > limit {
        let cut = list.len() - limit;
        list.drain(0..cut);
    }
}

fn trim_recent(recent: &mut Recent) {
    trim_list(&mut recent.tracks, TRACK_LIMIT);
    trim_list(&mut recent.artists, ARTIST_LIMIT);
}

fn string_list(value: &Value, key: &str) -> Vec<String> {
    value
        .get(key)
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|item| !item.is_empty())
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

pub fn load() -> Recent {
    load_from(&default_path())
}

pub fn load_from(path: &Path) -> Recent {
    let Ok(text) = std::fs::read_to_string(path) else {
        return Recent::default();
    };
    let Ok(value) = serde_json::from_str::<Value>(&text) else {
        return Recent::default();
    };
    let mut recent = Recent {
        tracks: string_list(&value, "tracks"),
        artists: string_list(&value, "artists"),
    };
    trim_recent(&mut recent);
    recent
}

pub fn save(recent: &Recent) -> std::io::Result<()> {
    save_to(&default_path(), recent)
}

pub fn save_to(path: &Path, recent: &Recent) -> std::io::Result<()> {
    if let Some(parent) = path.parent().filter(|parent| !parent.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)?;
    }
    let mut trimmed = recent.clone();
    trim_recent(&mut trimmed);
    let document = json!({
        "version": 1,
        "tracks": trimmed.tracks,
        "artists": trimmed.artists,
    });
    let text = serde_json::to_string_pretty(&document)?;
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("zen_recent.json");
    let tmp = path.with_file_name(format!(".{name}.{}.tmp", std::process::id()));
    if let Err(error) = std::fs::write(&tmp, text) {
        let _ = std::fs::remove_file(&tmp);
        return Err(error);
    }
    if let Err(error) = std::fs::rename(&tmp, path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(error);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrips_tracks_and_artists() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("zen_recent.json");
        let recent = Recent {
            tracks: vec!["1".into(), "2".into()],
            artists: vec!["a".into(), "b".into()],
        };
        save_to(&path, &recent).unwrap();
        let value: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(value["version"], 1);
        assert_eq!(load_from(&path), recent);
    }

    #[test]
    fn corrupt_file_is_empty() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("zen_recent.json");
        std::fs::write(&path, "not json").unwrap();
        let back = load_from(&path);
        assert!(back.tracks.is_empty());
        assert!(back.artists.is_empty());
    }

    #[test]
    fn trims_to_window_limits_on_save_and_load() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("zen_recent.json");
        let recent = Recent {
            tracks: (0..150).map(|i| i.to_string()).collect(),
            artists: (0..15).map(|i| format!("a{i}")).collect(),
        };
        save_to(&path, &recent).unwrap();
        let value: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(value["tracks"].as_array().unwrap().len(), TRACK_LIMIT);
        assert_eq!(value["artists"].as_array().unwrap().len(), ARTIST_LIMIT);

        let back = load_from(&path);
        assert_eq!(back.tracks.len(), TRACK_LIMIT);
        assert_eq!(back.tracks[0], "50");
        assert_eq!(back.tracks[TRACK_LIMIT - 1], "149");
        assert_eq!(back.artists.len(), ARTIST_LIMIT);
        assert_eq!(back.artists[0], "a5");
        assert_eq!(back.artists[ARTIST_LIMIT - 1], "a14");
    }

    #[test]
    fn removes_legacy_history_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("zen_history.json");
        std::fs::write(&path, "{}").unwrap();
        remove_legacy_at(&path);
        assert!(!path.exists());
        remove_legacy_at(&path);
    }

    #[test]
    fn save_replaces_file_and_leaves_no_temp_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("zen_recent.json");
        save_to(
            &path,
            &Recent {
                tracks: vec!["1".into()],
                artists: vec!["a".into()],
            },
        )
        .unwrap();
        let newer = Recent {
            tracks: vec!["2".into(), "3".into()],
            artists: vec!["b".into()],
        };
        save_to(&path, &newer).unwrap();
        assert_eq!(load_from(&path), newer);

        let names: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, vec!["zen_recent.json".to_owned()]);
    }
}
