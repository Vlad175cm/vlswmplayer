use serde_json::{json, Value};
use std::path::{Path, PathBuf};

pub const HISTORY_LIMIT: usize = 1000;
pub const ARTIST_LIMIT: usize = 10;

#[derive(Clone, Debug, Default)]
pub struct History {
    pub played: Vec<String>,
    pub artists: Vec<String>,
}

pub fn default_path() -> PathBuf {
    if let Some(dir) = std::env::var_os("XDG_DATA_HOME").filter(|v| !v.is_empty()) {
        return PathBuf::from(dir).join("vlswmplayer/zen_history.json");
    }
    if let Some(home) = std::env::var_os("HOME").filter(|v| !v.is_empty()) {
        return PathBuf::from(home).join(".local/share/vlswmplayer/zen_history.json");
    }
    PathBuf::from("/tmp/vlswmplayer/zen_history.json")
}

pub fn load() -> History {
    load_from(&default_path())
}

pub fn load_from(path: &Path) -> History {
    let Ok(text) = std::fs::read_to_string(path) else {
        return History::default();
    };
    let Ok(value) = serde_json::from_str::<Value>(&text) else {
        return History::default();
    };
    let played = value
        .get("played")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    let artists = value
        .get("artists")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    History {
        played,
        artists,
    }
}

pub fn save(history: &History) -> std::io::Result<()> {
    save_to(&default_path(), history)
}

pub fn save_to(path: &Path, history: &History) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let document = json!({
        "version": 1,
        "played": history.played,
        "artists": history.artists,
    });
    std::fs::write(path, serde_json::to_string_pretty(&document)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrips() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("zen_history.json");
        let history = History {
            played: vec!["1".into(), "2".into()],
            artists: vec!["a".into(), "b".into()],
        };
        save_to(&path, &history).unwrap();
        let back = load_from(&path);
        assert_eq!(back.played, history.played);
        assert_eq!(back.artists, history.artists);
    }

    #[test]
    fn corrupt_file_is_empty() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("zen_history.json");
        std::fs::write(&path, "not json").unwrap();
        let back = load_from(&path);
        assert!(back.played.is_empty());
        assert!(back.artists.is_empty());
    }
}
