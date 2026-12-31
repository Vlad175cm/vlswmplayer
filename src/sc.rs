use serde_json::{Value, json};
use std::collections::HashSet;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Transcoding {
    pub url: String,
    pub preset: String,
    pub protocol: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Track {
    pub id: String,
    pub title: String,
    pub artist: String,
    pub artist_key: String,
    pub uploader_id: String,
    pub duration: u64,
    pub url: String,
    pub artwork: Option<String>,
    pub genre: String,
    pub tags: String,
    pub media: Vec<Transcoding>,
    pub track_authorization: String,
}

impl Default for Track {
    fn default() -> Self {
        Self {
            id: String::new(),
            title: String::new(),
            artist: String::new(),
            artist_key: String::new(),
            uploader_id: String::new(),
            duration: 0,
            url: String::new(),
            artwork: None,
            genre: String::new(),
            tags: String::new(),
            media: Vec::new(),
            track_authorization: String::new(),
        }
    }
}


fn text(value: Option<&Value>) -> Option<&str> {
    value.and_then(Value::as_str).filter(|s| !s.is_empty())
}

fn id_of(value: &Value) -> Option<String> {
    match value {
        Value::String(s) if !s.is_empty() => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

fn artist_from_title(title: &str) -> Option<String> {
    for separator in [" - ", " – ", " — ", " —"] {
        if let Some((artist, _)) = title.split_once(separator) {
            let artist = artist.trim();
            if artist.len() >= 2 && artist.len() <= 40 {
                return Some(artist.to_owned());
            }
        }
    }
    None
}

pub fn parse_search(json: &str) -> Result<Vec<Track>, String> {
    let root: Value = serde_json::from_str(json).map_err(|e| e.to_string())?;
    let Some(entries) = root.get("entries").and_then(Value::as_array) else {
        return Ok(Vec::new());
    };

    let mut tracks = Vec::new();
    for entry in entries {
        let Some(id) = entry.get("id").and_then(id_of) else {
            continue;
        };
        let Some(url) = text(entry.get("url")) else {
            continue;
        };
        let duration = entry
            .get("duration")
            .and_then(Value::as_f64)
            .map(|d| d.round() as u64)
            .unwrap_or(0);
        let artwork = entry
            .get("thumbnails")
            .and_then(Value::as_array)
            .and_then(|list| list.last())
            .and_then(|thumb| text(thumb.get("url")))
            .map(str::to_owned);

        let title = text(entry.get("title")).unwrap_or("untitled").to_owned();
        let artist = text(entry.get("uploader")).unwrap_or("unknown").to_owned();
        let artist_key = artist_from_title(&title).unwrap_or_else(|| artist.clone());
        tracks.push(Track {
            id,
            title,
            artist_key,
            artist,
            uploader_id: String::new(),
            duration,
            url: url.to_owned(),
            artwork,
            genre: text(entry.get("genre")).unwrap_or("").to_owned(),
            tags: entry
                .get("tags")
                .and_then(Value::as_array)
                .map(|list| {
                    list.iter()
                        .filter_map(Value::as_str)
                        .collect::<Vec<_>>()
                        .join(" ")
                })
                .unwrap_or_default(),
            media: Vec::new(),
            track_authorization: String::new(),
        });
    }
    Ok(tracks)
}

pub fn search_args(query: &str) -> Vec<String> {
    vec![
        "--flat-playlist".to_owned(),
        "-J".to_owned(),
        "--no-warnings".to_owned(),
        "--socket-timeout".to_owned(),
        "8".to_owned(),
        format!("scsearch10:{query}"),
    ]
}

pub fn resolve_ytdlp(explicit: Option<&Path>) -> Option<PathBuf> {
    if let Some(path) = explicit {
        if path.is_file() {
            return Some(path.to_path_buf());
        }
    }

    if let Some(path) = std::env::var_os("VLSWMPLAYER_YTDLP") {
        let path = PathBuf::from(path);
        if path.is_file() {
            return Some(path);
        }
    }

    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let bundled = dir.join("yt-dlp");
            if bundled.is_file() {
                return Some(bundled);
            }
        }
    }

    let path_var = std::env::var_os("PATH")?;
    std::env::split_paths(&path_var)
        .map(|dir| dir.join("yt-dlp"))
        .find(|candidate| candidate.is_file())
}

pub fn search(query: &str, ytdlp: &Path) -> Result<Vec<Track>, String> {
    search_with_timeout(query, ytdlp, std::time::Duration::from_secs(20))
}

pub fn search_with_timeout(
    query: &str,
    ytdlp: &Path,
    timeout: std::time::Duration,
) -> Result<Vec<Track>, String> {
    use std::io::Read;

    let mut child = std::process::Command::new(ytdlp)
        .args(search_args(query))
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| e.to_string())?;

    let mut stdout = child.stdout.take().expect("piped stdout");
    let mut stderr = child.stderr.take().expect("piped stderr");
    let deadline = std::time::Instant::now() + timeout;

    loop {
        match child.try_wait().map_err(|e| e.to_string())? {
            Some(status) => {
                let mut out = Vec::new();
                let mut err = Vec::new();
                stdout.read_to_end(&mut out).map_err(|e| e.to_string())?;
                stderr.read_to_end(&mut err).map_err(|e| e.to_string())?;
                if !status.success() {
                    return Err(String::from_utf8_lossy(&err).trim().to_owned());
                }
                return parse_search(&String::from_utf8_lossy(&out));
            }
            None => {
                if std::time::Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err("TIMEOUT".to_owned());
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
        }
    }
}

fn encode(value: &str) -> String {
    let mut out = String::new();
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char)
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

fn http_get_timeout(url: &str, secs: u64) -> Result<String, String> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(std::time::Duration::from_secs(secs)))
        .build()
        .into();
    let mut response = agent
        .get(url)
        .header("User-Agent", "Mozilla/5.0 (X11; Linux x86_64)")
        .call()
        .map_err(|e| e.to_string())?;
    let body = response.body_mut().read_to_vec().map_err(|e| e.to_string())?;
    String::from_utf8(body).map_err(|e| e.to_string())
}

fn http_get(url: &str) -> Result<String, String> {
    http_get_timeout(url, 8)
}

pub fn is_auth_error(error: &str) -> bool {
    error.contains("401") || error.contains("403")
}

fn with_client_id(url: &str, cid: &str) -> String {
    if url.contains("client_id=") {
        url.to_owned()
    } else if url.contains('?') {
        format!("{url}&client_id={}", encode(cid))
    } else {
        format!("{url}?client_id={}", encode(cid))
    }
}

/// Follows SoundCloud's `next_href` pagination and merges every page's
/// `collection` into one JSON document. A later-page failure keeps the pages
/// already fetched; a first-page failure is returned as an error.
fn fetch_collection_pages(
    first_url: &str,
    cid: &str,
    max_pages: usize,
) -> Result<String, String> {
    fetch_collection_pages_with(first_url, cid, max_pages, http_get)
}

fn fetch_collection_pages_with<F>(
    first_url: &str,
    cid: &str,
    max_pages: usize,
    mut fetch: F,
) -> Result<String, String>
where
    F: FnMut(&str) -> Result<String, String>,
{
    let mut collection = Vec::new();
    let mut next = Some(first_url.to_owned());
    let mut visited = HashSet::new();
    let mut pages = 0;
    while let Some(url) = next.take() {
        if pages >= max_pages || !visited.insert(url.clone()) {
            break;
        }
        let request_url = with_client_id(&url, cid);
        let body = match fetch(&request_url) {
            Ok(body) => body,
            Err(error) if pages == 0 || is_auth_error(&error) => return Err(error),
            Err(_) => break,
        };
        let value: Value = match serde_json::from_str(&body) {
            Ok(value) => value,
            Err(error) if pages == 0 => return Err(error.to_string()),
            Err(_) => break,
        };
        if let Some(items) = value.get("collection").and_then(Value::as_array) {
            collection.extend(items.iter().cloned());
        }
        next = value
            .get("next_href")
            .and_then(Value::as_str)
            .filter(|href| !href.is_empty())
            .map(str::to_owned);
        pages += 1;
    }
    serde_json::to_string(&json!({ "collection": collection })).map_err(|e| e.to_string())
}

pub fn parse_client_id(text: &str) -> Option<String> {
    let value: Value = serde_json::from_str(text).ok()?;
    value
        .get("data")
        .and_then(Value::as_str)
        .filter(|s| s.len() >= 20)
        .map(str::to_owned)
}

pub fn client_id_path() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("XDG_CACHE_HOME").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(dir).join("vlswmplayer/client_id"));
    }
    let home = std::env::var_os("HOME").filter(|v| !v.is_empty())?;
    Some(PathBuf::from(home).join(".cache/vlswmplayer/client_id"))
}

fn read_client_id_file(path: &Path) -> Option<String> {
    let text = std::fs::read_to_string(path).ok()?;
    let id = text.trim();
    if id.len() == 32 && id.chars().all(|c| c.is_ascii_alphanumeric()) {
        Some(id.to_owned())
    } else {
        None
    }
}

fn save_client_id(id: &str) {
    let Some(path) = client_id_path() else { return };
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::write(path, id);
}

fn http_head_len(url: &str, secs: u64) -> Option<u64> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(std::time::Duration::from_secs(secs)))
        .build()
        .into();
    let response = agent
        .head(url)
        .header("User-Agent", "Mozilla/5.0 (X11; Linux x86_64)")
        .call()
        .ok()?;
    response
        .headers()
        .get("content-length")?
        .to_str()
        .ok()?
        .parse()
        .ok()
}

/// Last-resort id, same one the iOS client ships with. It is replaced by the
/// scraped value as soon as that succeeds.
pub const FALLBACK_CLIENT_ID: &str = "EIaYzZALUWVfppZ7Y5MXb70vtNM4b2D3";

pub fn find_client_id(js: &str) -> Option<String> {
    for (index, _) in js.match_indices("client_id") {
        let rest = &js[index + "client_id".len()..];
        let rest = rest.trim_start_matches(|c: char| {
            c == ':' || c == '=' || c == '"' || c == '\'' || c.is_whitespace()
        });
        let candidate: String = rest.chars().take(32).collect();
        if candidate.len() == 32 && candidate.chars().all(|c| c.is_ascii_alphanumeric()) {
            let next = rest.chars().nth(32);
            if !next.is_some_and(|c| c.is_ascii_alphanumeric()) {
                return Some(candidate);
            }
        }
    }
    None
}

fn asset_urls(html: &str) -> Vec<String> {
    const NEEDLE: &str = "https://a-v2.sndcdn.com/assets/";
    let mut out: Vec<String> = Vec::new();
    let mut rest = html;
    while let Some(pos) = rest.find(NEEDLE) {
        let tail = &rest[pos..];
        let end = tail
            .find(|c: char| c == '"' || c == '\'' || c == ' ' || c == '<' || c == '\\')
            .unwrap_or(tail.len());
        let url = &tail[..end];
        if url.ends_with(".js") && !out.iter().any(|known| known == url) {
            out.push(url.to_owned());
        }
        rest = &tail[end.max(1)..];
        if out.len() >= 12 {
            break;
        }
    }
    out
}

/// Scrapes soundcloud.com for a fresh client id and caches it.
pub fn fetch_client_id() -> Option<String> {
    let html = http_get_timeout("https://soundcloud.com/", 6).ok()?;
    let mut sized: Vec<(u64, String)> = asset_urls(&html)
        .into_iter()
        .map(|url| (http_head_len(&url, 3).unwrap_or(0), url))
        .collect();
    // The client id lives in the biggest app bundle, so try that one first.
    sized.sort_by(|a, b| b.0.cmp(&a.0));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    for (_, asset) in sized.into_iter().take(12) {
        if std::time::Instant::now() >= deadline {
            break;
        }
        let Ok(js) = http_get_timeout(&asset, 8) else {
            continue;
        };
        if let Some(id) = find_client_id(&js) {
            save_client_id(&id);
            return Some(id);
        }
    }
    None
}

pub fn client_id() -> Option<String> {
    if let Some(path) = client_id_path() {
        if let Some(id) = read_client_id_file(&path) {
            return Some(id);
        }
    }
    if let Some(home) = std::env::var_os("HOME") {
        let path = PathBuf::from(home).join(".cache/yt-dlp/soundcloud/client_id.json");
        if let Ok(text) = std::fs::read_to_string(path) {
            if let Some(id) = parse_client_id(&text) {
                return Some(id);
            }
        }
    }
    Some(FALLBACK_CLIENT_ID.to_owned())
}

fn artwork_big(url: &str) -> String {
    url.replace("-large.", "-t500x500.")
}

pub fn parse_api_search(json: &str) -> Result<Vec<Track>, String> {
    let root: Value = serde_json::from_str(json).map_err(|e| e.to_string())?;
    let Some(items) = root.get("collection").and_then(Value::as_array) else {
        return Ok(Vec::new());
    };
    let mut tracks = Vec::new();
    for item in items {
        if item.get("kind").and_then(Value::as_str) != Some("track") {
            continue;
        }
        if let Some(track) = track_from_api(item) {
            if !track.media.is_empty() {
                tracks.push(track);
            }
        }
    }
    Ok(tracks)
}

/// Parses the plain array returned by `/tracks?ids=...`.
pub fn parse_tracks_array(json: &str, require_media: bool) -> Result<Vec<Track>, String> {
    let root: Value = serde_json::from_str(json).map_err(|e| e.to_string())?;
    let Some(items) = root.as_array() else {
        return Ok(Vec::new());
    };
    Ok(items
        .iter()
        .filter_map(track_from_api)
        .filter(|track| !require_media || !track.media.is_empty())
        .collect())
}

fn track_from_api(item: &Value) -> Option<Track> {
    let id = item.get("id").and_then(id_of)?;
    let permalink = text(item.get("permalink_url"))?.to_owned();
    let duration = item
        .get("duration")
        .and_then(Value::as_f64)
        .map(|ms| (ms / 1000.0).round() as u64)
        .unwrap_or(0);
    let media = item
        .get("media")
        .and_then(|m| m.get("transcodings"))
        .and_then(Value::as_array)
        .map(|list| {
            list.iter()
                .filter_map(|t| {
                    let protocol = text(t.get("format").and_then(|f| f.get("protocol")))
                        .unwrap_or("")
                        .to_owned();
                    if protocol.contains("encrypted") {
                        return None;
                    }
                    Some(Transcoding {
                        url: text(t.get("url"))?.to_owned(),
                        preset: text(t.get("preset")).unwrap_or("").to_owned(),
                        protocol,
                    })
                })
                .collect()
        })
        .unwrap_or_default();

    let artist = text(item.get("user").and_then(|u| u.get("username")))
        .unwrap_or("unknown")
        .to_owned();
    let uploader_id = item
        .get("user")
        .and_then(|user| user.get("id"))
        .and_then(id_of)
        .unwrap_or_default();
    let title = text(item.get("title")).unwrap_or("untitled").to_owned();
    let artist_key = text(item.get("publisher_metadata").and_then(|p| p.get("artist")))
        .map(str::to_owned)
        .or_else(|| artist_from_title(&title))
        .unwrap_or_else(|| artist.clone());

    Some(Track {
        id,
        title,
        artist,
        artist_key,
        uploader_id,
        duration,
        url: permalink,
        artwork: text(item.get("artwork_url")).map(artwork_big),
        genre: text(item.get("genre")).unwrap_or("").to_owned(),
        tags: text(item.get("tag_list")).unwrap_or("").to_owned(),
        media,
        track_authorization: text(item.get("track_authorization"))
            .unwrap_or("")
            .to_owned(),
    })
}

pub fn search_api(query: &str, cid: &str) -> Result<Vec<Track>, String> {
    let url = format!(
        "https://api-v2.soundcloud.com/search/tracks?q={}&client_id={}&limit=10",
        encode(query),
        encode(cid)
    );
    parse_api_search(&http_get(&url)?)
}

pub fn related_json(id: &str, cid: &str, limit: usize) -> Result<String, String> {
    let url = format!(
        "https://api-v2.soundcloud.com/tracks/{}/related?client_id={}&limit={}",
        encode(id),
        encode(cid),
        limit
    );
    http_get(&url)
}

#[allow(dead_code)]
pub fn related_tracks(id: &str, cid: &str, limit: usize) -> Result<Vec<Track>, String> {
    parse_api_search(&related_json(id, cid, limit)?)
}

pub fn parse_user_likes(json: &str) -> Result<Vec<Track>, String> {
    let root: Value = serde_json::from_str(json).map_err(|e| e.to_string())?;
    let Some(items) = root.get("collection").and_then(Value::as_array) else {
        return Ok(Vec::new());
    };
    let mut tracks = Vec::new();
    for item in items {
        if item.get("kind").and_then(Value::as_str) != Some("like") {
            continue;
        }
        let Some(track) = item.get("track") else {
            continue;
        };
        if let Some(track) = track_from_api(track)
            && !track.media.is_empty()
        {
            tracks.push(track);
        }
    }
    Ok(tracks)
}

pub fn user_likes_json(user_id: &str, cid: &str, limit: usize) -> Result<String, String> {
    let url = format!(
        "https://api-v2.soundcloud.com/users/{}/likes?client_id={}&limit={}",
        encode(user_id),
        encode(cid),
        limit
    );
    http_get(&url)
}

#[allow(dead_code)]
pub fn user_likes(user_id: &str, cid: &str, limit: usize) -> Result<Vec<Track>, String> {
    parse_user_likes(&user_likes_json(user_id, cid, limit)?)
}

pub fn parse_user_tracks(json: &str) -> Result<Vec<Track>, String> {
    let root: Value = serde_json::from_str(json).map_err(|e| e.to_string())?;
    let Some(items) = root.get("collection").and_then(Value::as_array) else {
        return Ok(Vec::new());
    };
    let mut tracks = Vec::new();
    for item in items {
        if let Some(kind) = item.get("kind").and_then(Value::as_str)
            && kind != "track"
        {
            continue;
        }
        let value = item.get("track").unwrap_or(item);
        if let Some(track) = track_from_api(value)
            && !track.media.is_empty()
        {
            tracks.push(track);
        }
    }
    Ok(tracks)
}

pub fn user_tracks_json(user_id: &str, cid: &str, limit: usize) -> Result<String, String> {
    let url = format!(
        "https://api-v2.soundcloud.com/users/{}/tracks?client_id={}&limit={}",
        encode(user_id),
        encode(cid),
        limit
    );
    http_get(&url)
}

/// Fetches every page of an uploader's tracks, following `next_href`.
pub fn user_tracks_json_all(user_id: &str, cid: &str) -> Result<String, String> {
    let url = format!(
        "https://api-v2.soundcloud.com/users/{}/tracks?client_id={}&limit=100&linked_partitioning=1",
        encode(user_id),
        encode(cid)
    );
    fetch_collection_pages(&url, cid, 50)
}

#[allow(dead_code)]
pub fn user_tracks(user_id: &str, cid: &str, limit: usize) -> Result<Vec<Track>, String> {
    parse_user_tracks(&user_tracks_json(user_id, cid, limit)?)
}

/// Fetches full track objects for ids, in chunks the API accepts.
pub fn api_tracks(ids: &[String], cid: &str) -> Result<Vec<Track>, String> {
    let mut out = Vec::new();
    for chunk in ids.chunks(50) {
        let joined = chunk
            .iter()
            .map(|id| encode(id))
            .collect::<Vec<_>>()
            .join(",");
        let url = format!(
            "https://api-v2.soundcloud.com/tracks?ids={}&client_id={}",
            joined,
            encode(cid)
        );
        out.extend(parse_tracks_array(&http_get(&url)?, false)?);
    }
    Ok(out)
}

pub fn api_track(id: &str, cid: &str) -> Result<Track, String> {
    let url = format!(
        "https://api-v2.soundcloud.com/tracks/{}?client_id={}",
        encode(id),
        encode(cid)
    );
    let value: Value = serde_json::from_str(&http_get(&url)?).map_err(|e| e.to_string())?;
    track_from_api(&value).ok_or_else(|| "bad track json".to_owned())
}

pub fn pick_transcoding(media: &[Transcoding]) -> Option<&Transcoding> {
    for preset in ["aac_160k", "abr_sq", "aac_96k"] {
        if let Some(found) = media.iter().find(|t| t.preset == preset) {
            return Some(found);
        }
    }
    media.first()
}

pub fn parse_stream_url(json: &str) -> Option<String> {
    let value: Value = serde_json::from_str(json).ok()?;
    value
        .get("url")
        .and_then(Value::as_str)
        .map(str::to_owned)
}

pub fn resolve_stream(track: &Track, cid: &str) -> Result<String, String> {
    let transcoding = pick_transcoding(&track.media).ok_or("no transcoding")?;
    let url = format!(
        "{}?client_id={}&track_authorization={}",
        transcoding.url,
        encode(cid),
        encode(&track.track_authorization)
    );
    parse_stream_url(&http_get(&url)?).ok_or_else(|| "no stream url".to_owned())
}

pub fn cache_args(url: &str, out: &Path) -> Vec<String> {
    vec![
        "-f".to_owned(),
        "bestaudio".to_owned(),
        "--no-playlist".to_owned(),
        "--no-warnings".to_owned(),
        "--socket-timeout".to_owned(),
        "15".to_owned(),
        "-o".to_owned(),
        out.to_string_lossy().into_owned(),
        url.to_owned(),
    ]
}

pub fn ytdlp_stream(url: &str, ytdlp: &Path) -> Result<String, String> {
    let output = std::process::Command::new(ytdlp)
        .args([
            "-g",
            "-f",
            "bestaudio",
            "--no-warnings",
            "--socket-timeout",
            "15",
            url,
        ])
        .output()
        .map_err(|e| e.to_string())?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).trim().to_owned());
    }
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .next()
        .map(str::to_owned)
        .filter(|line| line.starts_with("http"))
        .ok_or_else(|| "no url".to_owned())
}

/// Fast path: api-v2 with a cached client id, refreshing it once, then yt-dlp.
pub fn search_fast(query: &str, ytdlp: &Path) -> Result<Vec<Track>, String> {
    if let Some(cid) = client_id() {
        if let Ok(tracks) = search_api(query, &cid) {
            return Ok(tracks);
        }
    }
    if let Some(cid) = fetch_client_id() {
        if let Ok(tracks) = search_api(query, &cid) {
            return Ok(tracks);
        }
    }
    search(query, ytdlp)
}

/// Stream URL for a track: api-v2 first, refresh once, then yt-dlp.
pub fn stream_url(track: &Track, ytdlp: &Path) -> Result<String, String> {
    if let Some(cid) = client_id() {
        if let Ok(url) = api_stream(track, &cid) {
            return Ok(url);
        }
    }
    if let Some(cid) = fetch_client_id() {
        if let Ok(url) = api_stream(track, &cid) {
            return Ok(url);
        }
    }
    ytdlp_stream(&track.url, ytdlp)
}

fn api_stream(track: &Track, cid: &str) -> Result<String, String> {
    let ready = hydrate(track, cid)?;
    resolve_stream(&ready, cid)
}

/// Tracks restored from likes carry no media, so ask api-v2 for a fresh copy.
pub fn hydrate(track: &Track, cid: &str) -> Result<Track, String> {
    if track.media.is_empty() {
        api_track(&track.id, cid)
    } else {
        Ok(track.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIXTURE: &str = include_str!("../tests/fixtures/search.json");

    #[test]
    fn parses_fixture() {
        let tracks = parse_search(FIXTURE).unwrap();
        assert_eq!(tracks.len(), 3);
        assert_eq!(tracks[0].id, "2268857915");
        assert_eq!(tracks[0].title, "Xtal");
        assert_eq!(tracks[0].artist, "aphextwin");
        assert_eq!(tracks[0].duration, 293);
        assert_eq!(
            tracks[0].artwork.as_deref(),
            Some("https://i1.sndcdn.com/a-original.png")
        );
    }

    #[test]
    fn missing_artist_and_duration_are_safe() {
        let tracks = parse_search(FIXTURE).unwrap();
        assert_eq!(tracks[1].artist, "unknown");
        assert_eq!(tracks[1].duration, 228);
        assert_eq!(tracks[2].duration, 0);
        assert_eq!(tracks[2].artwork, None);
    }

    #[test]
    fn garbage_is_an_error_not_a_panic() {
        assert!(parse_search("not json").is_err());
        assert!(parse_search("{}").is_ok());
        assert_eq!(parse_search("{}").unwrap().len(), 0);
    }

    #[test]
    fn entries_without_url_are_skipped() {
        let json = r#"{"entries":[{"id":"1","title":"no url"},{"id":"2","url":"u"}]}"#;
        let tracks = parse_search(json).unwrap();
        assert_eq!(tracks.len(), 1);
        assert_eq!(tracks[0].id, "2");
    }

    #[test]
    fn search_args_request_json() {
        let a = search_args("aphex twin");
        assert!(a.contains(&"scsearch10:aphex twin".to_string()));
        assert!(a.contains(&"-J".to_string()));
        assert!(a.contains(&"--flat-playlist".to_string()));
    }

    #[test]
    fn search_times_out_instead_of_hanging() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let fake = dir.path().join("yt-dlp");
        std::fs::write(&fake, "#!/bin/sh\nsleep 30\n").unwrap();
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();

        let started = std::time::Instant::now();
        let result = search_with_timeout("x", &fake, std::time::Duration::from_millis(300));
        assert!(result.is_err());
        assert!(started.elapsed() < std::time::Duration::from_secs(5));
    }

#[test]
    #[ignore]
    fn manual_search() {
        let ytdlp = resolve_ytdlp(None).expect("yt-dlp not found");
        let tracks = search("aphex twin", &ytdlp).unwrap();
        assert!(!tracks.is_empty());
        for t in tracks.iter().take(3) {
            println!("{} — {} ({})", t.artist, t.title, t.duration);
        }
    }

    #[test]
    fn parses_client_id_cache() {
        let good = r#"{"yt-dlp_version":"1","data":"abcdefghijklmnopqrstuvwxyz012345"}"#;
        assert_eq!(
            parse_client_id(good).as_deref(),
            Some("abcdefghijklmnopqrstuvwxyz012345")
        );
        assert_eq!(parse_client_id("junk"), None);
        assert_eq!(parse_client_id(r#"{"data":"short"}"#), None);
    }

    #[test]
    fn parses_api_search() {
        let json = include_str!("../tests/fixtures/api_search.json");
        let tracks = parse_api_search(json).unwrap();
        assert_eq!(tracks.len(), 2);
        assert_eq!(tracks[0].artist, "idk");
        assert_eq!(tracks[0].duration, 228);
        assert_eq!(
            tracks[0].artwork.as_deref(),
            Some("https://i1.sndcdn.com/artworks-abc-t500x500.png")
        );
        assert_eq!(tracks[0].media.len(), 2);
        assert_eq!(tracks[1].artwork, None);
        assert_eq!(tracks[1].media.len(), 1);
    }

    #[test]
    fn picks_160k_transcoding() {
        let media = vec![
            Transcoding {
                url: "abr".into(),
                preset: "abr_sq".into(),
                protocol: "hls".into(),
            },
            Transcoding {
                url: "best".into(),
                preset: "aac_160k".into(),
                protocol: "hls".into(),
            },
        ];
        assert_eq!(pick_transcoding(&media).unwrap().url, "best");
    }

    #[test]
    fn drops_drm_only_tracks() {
        let json = r#"{"collection":[
            {"id":1,"kind":"track","title":"drm","permalink_url":"p",
             "media":{"transcodings":[{"url":"u","preset":"aac_160k",
             "format":{"protocol":"cbc-encrypted-hls"}}]}},
            {"id":2,"kind":"track","title":"ok","permalink_url":"p",
             "media":{"transcodings":[{"url":"u","preset":"aac_160k",
             "format":{"protocol":"hls"}}]}}
        ]}"#;
        let tracks = parse_api_search(json).unwrap();
        assert_eq!(tracks.len(), 1);
        assert_eq!(tracks[0].title, "ok");
    }

    #[test]
    fn encodes_query() {
        assert_eq!(encode("aphex twin"), "aphex%20twin");
        assert_eq!(encode("a/b"), "a%2Fb");
    }

    #[test]
    fn cache_args_write_to_a_fixed_file() {
        let args = cache_args("https://example/track", std::path::Path::new("/tmp/42.audio"));
        assert!(args.contains(&"bestaudio".to_string()));
        assert!(args.contains(&"/tmp/42.audio".to_string()));
    }

    #[test]
    fn parses_stream_url() {
        assert_eq!(
            parse_stream_url(r#"{"url":"https://x/y"}"#).as_deref(),
            Some("https://x/y")
        );
        assert_eq!(parse_stream_url("{}"), None);
    }

    #[test]
    fn finds_client_id_in_minified_js() {
        let js = r#"t={"client_id":"abcdefghijklmnopqrstuvwxyz012345","x":1}"#;
        assert_eq!(
            find_client_id(js).as_deref(),
            Some("abcdefghijklmnopqrstuvwxyz012345")
        );
        let eq = "var u='client_id=abcdefghijklmnopqrstuvwxyz012345&foo=1'";
        assert_eq!(
            find_client_id(eq).as_deref(),
            Some("abcdefghijklmnopqrstuvwxyz012345")
        );
        assert_eq!(find_client_id(r#"client_id:"short""#), None);
        assert_eq!(find_client_id("nothing here"), None);
    }

    #[test]
    fn extracts_unique_js_assets() {
        let html = r#"
            <script src="https://a-v2.sndcdn.com/assets/42-abc.js"></script>
            <script src="https://a-v2.sndcdn.com/assets/42-abc.js"></script>
            <script src="https://a-v2.sndcdn.com/assets/43-def.js"></script>
            <script src="https://a-v2.sndcdn.com/assets/logo.png"></script>
        "#;
        let urls = asset_urls(html);
        assert_eq!(urls.len(), 2);
        assert!(urls[0].ends_with("42-abc.js"));
        assert!(urls[1].ends_with("43-def.js"));
    }

    #[test]
    fn reads_client_id_cache() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("client_id");
        std::fs::write(&path, "abcdefghijklmnopqrstuvwxyz012345\n").unwrap();
        assert_eq!(
            read_client_id_file(&path).as_deref(),
            Some("abcdefghijklmnopqrstuvwxyz012345")
        );
        std::fs::write(&path, "short").unwrap();
        assert_eq!(read_client_id_file(&path), None);
    }

    #[test]
    fn extracts_artist_from_title() {
        assert_eq!(
            artist_from_title("Aphex Twin - Pulsewidth").as_deref(),
            Some("Aphex Twin")
        );
        assert_eq!(
            artist_from_title("Кровосток – Биография").as_deref(),
            Some("Кровосток")
        );
        assert_eq!(artist_from_title("no separator").as_deref(), None);
        assert_eq!(artist_from_title(" - broken").as_deref(), None);
    }

    #[test]
    fn parses_batch_tracks_with_optional_media() {        let json = r#"[
            {"id":1,"title":"with","permalink_url":"p","duration":1000,
             "genre":"Ambient","tag_list":"chill",
             "media":{"transcodings":[{"url":"u","preset":"aac_160k",
              "format":{"protocol":"hls"}}]}},
            {"id":2,"title":"without","permalink_url":"p","duration":1000,
             "genre":"Rap"}
        ]"#;
        let with_media = parse_tracks_array(json, true).unwrap();
        let without_media = parse_tracks_array(json, false).unwrap();
        assert_eq!(with_media.len(), 1);
        assert_eq!(without_media.len(), 2);
        assert_eq!(without_media[0].genre, "Ambient");
        assert_eq!(without_media[0].tags, "chill");
        assert_eq!(without_media[1].genre, "Rap");
    }

    #[test]
    fn parses_user_likes_with_uploader_id_and_media() {
        let json = r#"{
            "collection": [
                {
                    "kind": "like",
                    "track": {
                        "id": 101,
                        "title": "Liked",
                        "duration": 120000,
                        "permalink_url": "https://soundcloud.com/a/liked",
                        "user": {"id": 77, "username": "artist-a"},
                        "media": {"transcodings": [
                            {"url": "https://media/1", "preset": "aac_160k",
                             "format": {"protocol": "hls"}}
                        ]}
                    }
                },
                {"kind": "track", "id": 102, "title": "Not a like",
                 "permalink_url": "p", "user": {"id": 5, "username": "b"}},
                {
                    "kind": "like",
                    "track": {
                        "id": 103,
                        "title": "No media",
                        "permalink_url": "https://soundcloud.com/a/no-media",
                        "user": {"id": 77, "username": "artist-a"},
                        "media": {"transcodings": [
                            {"url": "https://media/2", "preset": "aac_160k",
                             "format": {"protocol": "cbc-encrypted-hls"}}
                        ]}
                    }
                }
            ]
        }"#;
        let tracks = parse_user_likes(json).unwrap();
        assert_eq!(tracks.len(), 1);
        assert_eq!(tracks[0].id, "101");
        assert_eq!(tracks[0].artist, "artist-a");
        assert_eq!(tracks[0].uploader_id, "77");
        assert_eq!(tracks[0].media.len(), 1);
        assert_eq!(tracks[0].duration, 120);
        assert_eq!(
            tracks[0].url,
            "https://soundcloud.com/a/liked"
        );
    }

    #[test]
    fn parses_user_tracks_collection() {
        let json = r#"{
            "collection": [
                {
                    "id": 201,
                    "kind": "track",
                    "title": "Own track",
                    "duration": 91000,
                    "permalink_url": "https://soundcloud.com/artist/own",
                    "user": {"id": "88", "username": "artist"},
                    "media": {"transcodings": [
                        {"url": "https://media/3", "preset": "aac_96k",
                         "format": {"protocol": "hls"}}
                    ]}
                },
                {
                    "kind": "playlist",
                    "id": 999,
                    "title": "ignore"
                }
            ]
        }"#;
        let tracks = parse_user_tracks(json).unwrap();
        assert_eq!(tracks.len(), 1);
        assert_eq!(tracks[0].id, "201");
        assert_eq!(tracks[0].uploader_id, "88");
        assert_eq!(tracks[0].artist, "artist");
        assert_eq!(tracks[0].media[0].preset, "aac_96k");
    }

    #[test]
    fn malformed_user_collections_are_empty_or_errors() {
        assert!(parse_user_likes("not json").is_err());
        assert!(parse_user_tracks("not json").is_err());
        assert!(parse_user_likes("{}").unwrap().is_empty());
        assert!(parse_user_tracks("{}").unwrap().is_empty());
    }

    #[test]
    fn recognizes_auth_errors() {
        assert!(is_auth_error("http status: 401"));
        assert!(is_auth_error("http status: 403"));
        assert!(!is_auth_error("timeout"));
    }

    #[test]
    fn next_href_url_gets_client_id_once() {
        assert_eq!(
            with_client_id("https://api/tracks?next=1", "abc"),
            "https://api/tracks?next=1&client_id=abc"
        );
        assert_eq!(
            with_client_id("https://api/tracks?client_id=abc&next=1", "other"),
            "https://api/tracks?client_id=abc&next=1"
        );
    }

    #[test]
    fn pagination_merges_pages_and_follows_next_href() {
        let mut urls = Vec::new();
        let body = fetch_collection_pages_with(
            "https://api/users/1/tracks?client_id=abc&limit=100",
            "abc",
            10,
            |url| {
                urls.push(url.to_owned());
                if urls.len() == 1 {
                    Ok(
                        r#"{"collection":[{"id":1,"kind":"track"}],"next_href":"https://api/next?cursor=2"}"#
                            .to_owned(),
                    )
                } else {
                    Ok(r#"{"collection":[{"id":2,"kind":"track"}]}"#.to_owned())
                }
            },
        )
        .unwrap();
        let value: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(value["collection"].as_array().unwrap().len(), 2);
        assert_eq!(value["collection"][1]["id"], 2);
        assert_eq!(
            urls,
            vec![
                "https://api/users/1/tracks?client_id=abc&limit=100".to_owned(),
                "https://api/next?cursor=2&client_id=abc".to_owned(),
            ]
        );
    }

    #[test]
    fn pagination_propagates_auth_error_on_later_pages() {
        let error = fetch_collection_pages_with(
            "https://api/users/1/tracks?client_id=abc",
            "abc",
            10,
            |url| {
                if url.contains("cursor=2") {
                    Err("http status: 401".to_owned())
                } else {
                    Ok(r#"{"collection":[],"next_href":"https://api/next?cursor=2"}"#.to_owned())
                }
            },
        )
        .unwrap_err();
        assert!(is_auth_error(&error));
    }

    #[test]
    #[ignore]
    fn manual_refresh_client_id() {
        let id = fetch_client_id().expect("client id");
        assert_eq!(id.len(), 32);
        assert!(id.chars().all(|c| c.is_ascii_alphanumeric()));
    }
}
