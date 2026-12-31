use crate::sc::Track;
use serde_json::{json, Value};
use std::path::Path;

pub const KIND: &str = "likes";

pub fn export(path: &Path, tracks: &[Track]) -> Result<(), String> {
    let items: Vec<Value> = tracks
        .iter()
        .map(|t| {
            json!({
                "id": t.id,
                "title": t.title,
                "artist": t.artist,
                "artist_key": t.artist_key,
                "uploader_id": t.uploader_id,
                "duration": t.duration,
                "url": t.url,
                "artwork": t.artwork,
                "genre": t.genre,
                "tags": t.tags,
            })
        })
        .collect();
    let document = json!({
        "app": "vlswmplayer",
        "version": 1,
        "kind": KIND,
        "tracks": items,
    });
    let text = serde_json::to_string_pretty(&document).map_err(|e| e.to_string())?;
    std::fs::write(path, text).map_err(|e| e.to_string())
}

pub fn import(path: &Path) -> Result<Vec<Track>, String> {
    let text = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
    let value: Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
    let items = if let Some(array) = value.as_array() {
        array.clone()
    } else if let Some(array) = value.get("tracks").and_then(Value::as_array) {
        array.clone()
    } else {
        return Err("no tracks in file".to_owned());
    };

    Ok(items
        .iter()
        .filter_map(|item| {
            let id = item.get("id")?.as_str()?.to_owned();
            let artist = item
                .get("artist")
                .and_then(Value::as_str)
                .unwrap_or("unknown")
                .to_owned();
            let artist_key = item
                .get("artist_key")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|key| !key.is_empty())
                .map(str::to_owned)
                .unwrap_or_default();
            let uploader_id = match item.get("uploader_id") {
                Some(Value::String(id)) => id.trim().to_owned(),
                Some(Value::Number(id)) => id.to_string(),
                _ => String::new(),
            };
            Some(Track {
                id,
                title: item
                    .get("title")
                    .and_then(Value::as_str)
                    .unwrap_or("untitled")
                    .to_owned(),
                artist_key,
                artist,
                uploader_id,
                duration: item.get("duration").and_then(Value::as_u64).unwrap_or(0),
                url: item
                    .get("url")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned(),
                artwork: item
                    .get("artwork")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                genre: item
                    .get("genre")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned(),
                tags: item
                    .get("tags")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned(),
                media: Vec::new(),
                track_authorization: String::new(),
            })
        })
        .collect())
}

/// Adds tracks that are not in `current` yet, returns how many were added.
pub fn merge(current: &mut Vec<Track>, incoming: Vec<Track>) -> usize {
    let mut added = 0;
    for track in incoming {
        if !current.iter().any(|existing| existing.id == track.id) {
            current.push(track);
            added += 1;
        }
    }
    added
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(id: &str) -> Track {
        Track {
            id: id.into(),
            title: format!("title {id}"),
            artist: "a".into(),
            duration: 100,
            url: "https://soundcloud.com/x".into(),
            artwork: Some("https://x/y.png".into()),
            ..Default::default()
        }
    }

    #[test]
    fn numeric_uploader_id_is_accepted_on_import() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("likes.json");
        let text = r#"{"kind":"likes","tracks":[
            {"id":"1","title":"t","artist":"a","uploader_id":456,"url":"u"},
            {"id":"2","title":"t2","artist":"b","uploader_id":"789","url":"u2"}
        ]}"#;
        std::fs::write(&path, text).unwrap();
        let imported = import(&path).unwrap();
        assert_eq!(imported[0].uploader_id, "456");
        assert_eq!(imported[1].uploader_id, "789");
        assert_eq!(imported[0].artist_key, "");
    }

    #[test]
    fn roundtrips_and_merges() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("likes.json");
        let mut source = vec![track("1"), track("2")];
        source[0].genre = "Ambient".into();
        source[0].tags = "chill".into();
        source[0].artist_key = "Normalized Artist".into();
        source[0].uploader_id = "42".into();
        export(&path, &source).unwrap();

        let imported = import(&path).unwrap();
        assert_eq!(imported.len(), 2);
        assert_eq!(imported[0].genre, "Ambient");
        assert_eq!(imported[0].tags, "chill");
        assert_eq!(imported[0].artist_key, "Normalized Artist");
        assert_eq!(imported[0].uploader_id, "42");
        assert_eq!(imported[1].title, "title 2");
        assert_eq!(imported[1].uploader_id, "");

        let mut current = vec![track("1")];
        assert_eq!(merge(&mut current, imported), 1);
        assert_eq!(current.len(), 2);
    }

    #[test]
    fn imports_a_plain_array() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("plain.json");
        std::fs::write(&path, r#"[{"id":"7","title":"t","artist":"a","duration":5}]"#).unwrap();
        let tracks = import(&path).unwrap();
        assert_eq!(tracks.len(), 1);
        assert_eq!(tracks[0].id, "7");
    }

    #[test]
    fn rejects_garbage() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bad.json");
        std::fs::write(&path, "not json").unwrap();
        assert!(import(&path).is_err());
    }
}
