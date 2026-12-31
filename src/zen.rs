use crate::sc::Track;
use crate::zen_recent::{ARTIST_LIMIT, TRACK_LIMIT};
use std::collections::{HashMap, HashSet, VecDeque};

pub const QUEUE_TARGET: usize = 20;
pub const QUEUE_LOW: usize = 5;
pub const ARTIST_WINDOW: usize = 10;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Source {
    Related,
    Likes,
    Tracks,
}

impl Source {
    pub fn key(self) -> &'static str {
        match self {
            Source::Related => "related",
            Source::Likes => "likes",
            Source::Tracks => "tracks",
        }
    }
}

pub fn artist_of(track: &Track) -> String {
    let key = if track.artist_key.trim().is_empty() {
        &track.artist
    } else {
        &track.artist_key
    };
    key.trim().to_lowercase()
}

#[derive(Clone, Debug)]
pub struct Candidate {
    pub track: Track,
    pub signals: u32,
    pub same_artist: bool,
    pub from_related: bool,
    pub from_likes: bool,
    pub from_tracks: bool,
}

impl Candidate {
    pub fn accepted(&self) -> bool {
        self.signals >= 2 || self.same_artist
    }

    pub fn score(&self) -> i32 {
        self.signals as i32 * 10
            + if self.same_artist { 15 } else { 0 }
            + if self.from_likes { 2 } else { 0 }
            + if self.from_tracks { 3 } else { 0 }
    }
}

#[derive(Clone, Debug)]
pub struct Observation {
    pub seed_id: String,
    pub source: Source,
    pub tracks: Vec<Track>,
}

fn is_same_artist(track: &Track, uploaders: &HashSet<String>, artists: &HashSet<String>) -> bool {
    let uploader = track.uploader_id.trim();
    if !uploader.is_empty() && uploaders.contains(uploader) {
        return true;
    }
    let artist = artist_of(track);
    !artist.is_empty() && artists.contains(&artist)
}

/// Aggregates per-seed source observations into ranked candidates.
pub fn aggregate(seeds: &[Track], observations: &[Observation]) -> Vec<Candidate> {
    let uploaders: HashSet<String> = seeds
        .iter()
        .map(|track| track.uploader_id.trim().to_owned())
        .filter(|id| !id.is_empty())
        .collect();
    let artists: HashSet<String> = seeds
        .iter()
        .map(artist_of)
        .filter(|artist| !artist.is_empty())
        .collect();

    let mut by_id: HashMap<String, Candidate> = HashMap::new();
    let mut seen: HashSet<(String, Source, String)> = HashSet::new();

    for observation in observations {
        for track in &observation.tracks {
            if track.id.is_empty() {
                continue;
            }
            let seen_key = (
                observation.seed_id.clone(),
                observation.source,
                track.id.clone(),
            );
            if !seen.insert(seen_key) {
                continue;
            }
            let same_artist = is_same_artist(track, &uploaders, &artists);
            let candidate = by_id.entry(track.id.clone()).or_insert_with(|| Candidate {
                track: track.clone(),
                signals: 0,
                same_artist: false,
                from_related: false,
                from_likes: false,
                from_tracks: false,
            });
            candidate.signals += 1;
            candidate.same_artist |= same_artist;
            match observation.source {
                Source::Related => candidate.from_related = true,
                Source::Likes => candidate.from_likes = true,
                Source::Tracks => candidate.from_tracks = true,
            }
        }
    }

    let mut candidates: Vec<Candidate> = by_id.into_values().collect();
    candidates.sort_by(|a, b| {
        b.score()
            .cmp(&a.score())
            .then_with(|| a.track.id.cmp(&b.track.id))
    });
    candidates
}

fn trim_recent_tracks(tracks: &mut VecDeque<String>, set: &mut HashSet<String>) {
    while tracks.len() > TRACK_LIMIT {
        if let Some(old) = tracks.pop_front() {
            set.remove(&old);
        }
    }
}

#[derive(Clone, Debug)]
pub struct Zen {
    pub queue: Vec<Track>,
    pub index: usize,
    pub active: bool,
    pub loading: bool,
    pub serial: u64,
    pub error: Option<String>,
    recent_artists: VecDeque<String>,
    seen: HashSet<String>,
    excluded: HashSet<String>,
    liked: HashSet<String>,
    recent_tracks: VecDeque<String>,
    recent_track_set: HashSet<String>,
    played_artists: VecDeque<String>,
}

impl Zen {
    pub fn new() -> Self {
        Self {
            queue: Vec::new(),
            index: 0,
            active: false,
            loading: false,
            serial: 0,
            error: None,
            recent_artists: VecDeque::new(),
            seen: HashSet::new(),
            excluded: HashSet::new(),
            liked: HashSet::new(),
            recent_tracks: VecDeque::new(),
            recent_track_set: HashSet::new(),
            played_artists: VecDeque::new(),
        }
    }

    pub fn load_history(&mut self, played: Vec<String>, artists: Vec<String>) {
        self.recent_tracks.clear();
        self.recent_track_set.clear();
        for id in played {
            let id = id.trim().to_owned();
            if id.is_empty() || !self.recent_track_set.insert(id.clone()) {
                continue;
            }
            self.recent_tracks.push_back(id);
        }
        trim_recent_tracks(&mut self.recent_tracks, &mut self.recent_track_set);

        self.played_artists.clear();
        for artist in artists {
            let artist = artist.trim().to_lowercase();
            if artist.is_empty() {
                continue;
            }
            if let Some(position) = self.played_artists.iter().position(|known| known == &artist) {
                self.played_artists.remove(position);
            }
            self.played_artists.push_back(artist);
        }
        while self.played_artists.len() > ARTIST_LIMIT {
            self.played_artists.pop_front();
        }
    }

    pub fn history_snapshot(&self) -> (Vec<String>, Vec<String>) {
        (
            self.recent_tracks.iter().cloned().collect(),
            self.played_artists.iter().cloned().collect(),
        )
    }

    pub fn record_started(&mut self, track: &Track) {
        if !track.id.is_empty() {
            if let Some(position) = self
                .recent_tracks
                .iter()
                .position(|known| known == &track.id)
            {
                self.recent_tracks.remove(position);
            }
            self.recent_tracks.push_back(track.id.clone());
            self.recent_track_set.insert(track.id.clone());
            trim_recent_tracks(&mut self.recent_tracks, &mut self.recent_track_set);
        }
        let artist = artist_of(track);
        if !artist.is_empty() {
            if let Some(position) = self.played_artists.iter().position(|known| known == &artist) {
                self.played_artists.remove(position);
            }
            self.played_artists.push_back(artist);
            while self.played_artists.len() > ARTIST_LIMIT {
                self.played_artists.pop_front();
            }
        }
    }

    /// Stops the current wave but keeps the persistent recent window.
    pub fn stop_wave(&mut self) {
        self.queue.clear();
        self.index = 0;
        self.active = false;
        self.loading = false;
        self.error = None;
        self.recent_artists.clear();
        self.seen.clear();
        self.excluded.clear();
        self.liked.clear();
    }

    /// Drops the oldest tracks so the wave can continue when everything is exhausted.
    pub fn forget_oldest(&mut self, count: usize) -> usize {
        let mut removed = 0;
        for _ in 0..count {
            let Some(old) = self.recent_tracks.pop_front() else {
                break;
            };
            self.recent_track_set.remove(&old);
            removed += 1;
        }
        removed
    }

    pub fn begin(&mut self, likes: &[Track]) -> bool {
        self.queue.clear();
        self.index = 0;
        self.active = false;
        self.loading = false;
        self.serial += 1;
        self.error = None;
        self.recent_artists.clear();
        self.seen.clear();
        self.excluded.clear();
        self.liked = likes
            .iter()
            .map(|track| track.id.clone())
            .filter(|id| !id.is_empty())
            .collect();
        if !likes.iter().any(|track| !track.id.is_empty()) {
            return false;
        }
        self.active = true;
        true
    }

    pub fn current(&self) -> Option<&Track> {
        self.queue.get(self.index)
    }

    pub fn needs_refill(&self) -> bool {
        self.queue.len().saturating_sub(self.index + 1) < QUEUE_LOW
    }

    /// Adds candidates that pass the filters, best score first.
    pub fn enqueue(&mut self, candidates: &[Candidate]) {
        let mut ranked: Vec<&Candidate> = candidates
            .iter()
            .filter(|candidate| candidate.accepted())
            .collect();
        ranked.sort_by(|a, b| {
            b.score()
                .cmp(&a.score())
                .then_with(|| a.track.id.cmp(&b.track.id))
        });

        for candidate in ranked {
            if self.queue.len().saturating_sub(self.index) >= QUEUE_TARGET {
                break;
            }
            let track = &candidate.track;
            if !self.accepts(track) || !self.seen.insert(track.id.clone()) {
                continue;
            }
            let artist = artist_of(track);
            if !artist.is_empty() {
                if let Some(position) = self
                    .recent_artists
                    .iter()
                    .position(|known| known == &artist)
                {
                    self.recent_artists.remove(position);
                }
                self.recent_artists.push_back(artist);
                while self.recent_artists.len() > ARTIST_WINDOW {
                    self.recent_artists.pop_front();
                }
            }
            self.queue.push(track.clone());
        }
    }

    fn accepts_without_recent(&self, track: &Track) -> bool {
        if track.id.is_empty()
            || track.media.is_empty()
            || track.duration < 30
            || self.seen.contains(&track.id)
            || self.excluded.contains(&track.id)
            || self.liked.contains(&track.id)
        {
            return false;
        }
        let artist = artist_of(track);
        if artist.is_empty() {
            return true;
        }
        !self.recent_artists.contains(&artist) && !self.played_artists.contains(&artist)
    }

    fn accepts(&self, track: &Track) -> bool {
        self.accepts_without_recent(track) && !self.recent_track_set.contains(&track.id)
    }

    /// True when an accepted candidate is rejected solely because its id is
    /// still inside the persisted recent window, so forgetting old ids can help.
    pub fn blocked_by_recent(&self, candidates: &[Candidate]) -> bool {
        candidates.iter().any(|candidate| {
            candidate.accepted()
                && self.accepts_without_recent(&candidate.track)
                && self.recent_track_set.contains(&candidate.track.id)
        })
    }

    /// Moves to the next queued track. Returns None when the queue needs a refill.
    pub fn next(&mut self) -> Option<Track> {
        if self.index + 1 >= self.queue.len() {
            return None;
        }
        self.index += 1;
        self.queue.get(self.index).cloned()
    }

    pub fn previous(&mut self) -> Option<Track> {
        if self.index == 0 {
            return None;
        }
        self.index -= 1;
        self.queue.get(self.index).cloned()
    }

    /// User pressed next: exclude the current track from this wave only.
    pub fn skip(&mut self) -> Option<Track> {
        if let Some(track) = self.current().cloned() {
            self.excluded.insert(track.id.clone());
        }
        self.next()
    }

    pub fn mark_failed(&mut self) {
        if let Some(track) = self.current().cloned() {
            self.excluded.insert(track.id);
        }
    }

    /// Keeps the current playback position while adopting a freshly refilled queue.
    pub fn merge_queue(&mut self, other: Zen, forgotten: usize) {
        if other.queue.len() >= self.queue.len() {
            let other_recent: HashSet<String> = other.recent_tracks.iter().cloned().collect();
            self.queue = other.queue;
            self.seen = other.seen;
            self.recent_artists = other.recent_artists;
            if forgotten > 0 {
                let mut removed = 0;
                while removed < forgotten {
                    let Some(front) = self.recent_tracks.front() else {
                        break;
                    };
                    if other_recent.contains(front) {
                        break;
                    }
                    let Some(old) = self.recent_tracks.pop_front() else {
                        break;
                    };
                    self.recent_track_set.remove(&old);
                    removed += 1;
                }
            }
        }
        self.loading = false;
        if self.index >= self.queue.len() {
            self.index = self.queue.len().saturating_sub(1);
        }
    }
}

impl Default for Zen {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sc::Transcoding;

    fn track(id: &str, artist: &str) -> Track {
        Track {
            id: id.into(),
            title: format!("title {id}"),
            artist: artist.into(),
            artist_key: artist.into(),
            uploader_id: format!("uploader-{artist}"),
            duration: 180,
            url: format!("https://soundcloud.com/{artist}/{id}"),
            media: vec![Transcoding {
                url: "u".into(),
                preset: "aac_160k".into(),
                protocol: "hls".into(),
            }],
            ..Default::default()
        }
    }

    fn candidate(track: Track) -> Candidate {
        Candidate {
            track,
            signals: 2,
            same_artist: false,
            from_related: true,
            from_likes: false,
            from_tracks: false,
        }
    }

    fn observation(seed_id: &str, source: Source, tracks: Vec<Track>) -> Observation {
        Observation {
            seed_id: seed_id.into(),
            source,
            tracks,
        }
    }

    #[test]
    fn empty_likes_do_not_start() {
        let mut zen = Zen::new();
        assert!(!zen.begin(&[]));
        assert!(!zen.active);
    }

    #[test]
    fn aggregates_signals_per_distinct_seed_and_source() {
        let seeds = vec![track("seed", "seed")];
        let x = track("x", "other");
        let observations = vec![
            observation("seed", Source::Related, vec![x.clone(), x.clone()]),
            observation("seed", Source::Related, vec![x.clone()]),
            observation("seed", Source::Likes, vec![x.clone()]),
        ];
        let candidates = aggregate(&seeds, &observations);
        assert_eq!(candidates.len(), 1);
        assert_eq!(candidates[0].signals, 2);
        assert!(candidates[0].from_related);
        assert!(candidates[0].from_likes);
        assert!(!candidates[0].from_tracks);
        assert!(candidates[0].accepted());

        let mut observations = observations;
        observations.push(observation("seed", Source::Tracks, vec![x.clone()]));
        observations.push(observation("seed2", Source::Related, vec![x]));
        let candidates = aggregate(&seeds, &observations);
        assert_eq!(candidates[0].signals, 4);
        assert!(candidates[0].from_tracks);
    }

    #[test]
    fn single_signal_needs_same_artist() {
        let mut seed = track("seed", "Seed Artist");
        seed.uploader_id = "42".into();
        let seeds = vec![seed];

        let mut same_uploader = track("a", "Different Name");
        same_uploader.uploader_id = "42".into();
        let mut same_key = track("b", "Other");
        same_key.uploader_id = "99".into();
        same_key.artist_key = " seed artist ".into();
        let mut other = track("c", "Other");
        other.uploader_id = "99".into();

        let observations = vec![observation(
            "seed",
            Source::Related,
            vec![same_uploader, same_key, other],
        )];
        let candidates = aggregate(&seeds, &observations);
        let by_id = |id: &str| candidates.iter().find(|c| c.track.id == id).unwrap();
        assert!(by_id("a").same_artist);
        assert!(by_id("a").accepted());
        assert!(by_id("b").same_artist);
        assert!(by_id("b").accepted());
        assert!(!by_id("c").same_artist);
        assert!(!by_id("c").accepted());
    }

    #[test]
    fn score_uses_signals_same_artist_and_source_flags() {
        let candidate = Candidate {
            track: track("x", "x"),
            signals: 2,
            same_artist: true,
            from_related: true,
            from_likes: true,
            from_tracks: true,
        };
        assert_eq!(candidate.score(), 2 * 10 + 15 + 2 + 3);
        let plain = Candidate {
            signals: 1,
            same_artist: false,
            from_related: true,
            from_likes: false,
            from_tracks: false,
            ..candidate
        };
        assert_eq!(plain.score(), 10);
    }

    #[test]
    fn aggregate_ranks_higher_scores_first() {
        let seeds = vec![track("seed", "seed")];
        let observations = vec![
            observation("seed", Source::Related, vec![track("low", "a")]),
            observation("seed", Source::Related, vec![track("mid", "b")]),
            observation("seed", Source::Tracks, vec![track("mid", "b")]),
        ];
        let candidates = aggregate(&seeds, &observations);
        assert_eq!(candidates[0].track.id, "mid");
        assert_eq!(candidates[1].track.id, "low");
    }

    #[test]
    fn enqueue_filters_liked_seen_short_and_media_less() {
        let mut zen = Zen::new();
        zen.begin(&[track("liked", "seed")]);

        let mut short = track("short", "b");
        short.duration = 10;
        let mut no_media = track("nomedia", "c");
        no_media.media.clear();

        zen.enqueue(&[
            candidate(track("liked", "a")),
            candidate(short),
            candidate(no_media),
            candidate(track("ok", "d")),
        ]);
        assert_eq!(zen.queue.len(), 1);
        assert_eq!(zen.queue[0].id, "ok");
    }

    #[test]
    fn enqueue_skips_unaccepted_candidates() {
        let mut zen = Zen::new();
        zen.begin(&[track("seed", "seed")]);
        let mut weak = candidate(track("weak", "a"));
        weak.signals = 1;
        weak.same_artist = false;
        zen.enqueue(&[weak]);
        assert!(zen.queue.is_empty());
    }

    #[test]
    fn enqueue_does_not_repeat_artists_in_the_window() {
        let mut zen = Zen::new();
        zen.begin(&[track("seed", "seed")]);
        let candidates: Vec<Candidate> = (0..15)
            .map(|i| {
                candidate(track(
                    &format!("t{i:02}"),
                    if i < 3 { "same" } else { "other" },
                ))
            })
            .collect();
        zen.enqueue(&candidates);
        assert_eq!(zen.queue.len(), 2);
        assert_eq!(zen.queue[0].artist, "same");
        assert_eq!(zen.queue[1].artist, "other");
    }

    #[test]
    fn next_and_previous_walk_the_queue() {
        let mut zen = Zen::new();
        zen.begin(&[track("seed", "seed")]);
        zen.enqueue(&[
            candidate(track("1", "a")),
            candidate(track("2", "b")),
        ]);
        assert_eq!(zen.current().unwrap().id, "1");
        assert_eq!(zen.next().unwrap().id, "2");
        assert_eq!(zen.previous().unwrap().id, "1");
        assert!(zen.previous().is_none());
    }

    #[test]
    fn skip_excludes_current_from_the_wave_only() {
        let mut zen = Zen::new();
        zen.begin(&[track("seed", "seed")]);
        zen.enqueue(&[
            candidate(track("1", "a")),
            candidate(track("2", "b")),
        ]);
        assert_eq!(zen.skip().unwrap().id, "2");
        assert!(zen.excluded.contains("1"));

        zen.begin(&[track("seed", "seed")]);
        assert!(zen.excluded.is_empty());
        zen.enqueue(&[candidate(track("1", "a"))]);
        assert_eq!(zen.queue[0].id, "1");
    }

    #[test]
    fn recent_window_keeps_last_100_and_forgets_oldest() {
        let mut zen = Zen::new();
        zen.load_history((0..150).map(|i| i.to_string()).collect(), vec![]);
        let (played, _) = zen.history_snapshot();
        assert_eq!(played.len(), TRACK_LIMIT);
        assert_eq!(played[0], "50");
        assert_eq!(played[99], "149");

        zen.record_started(&track("new", "fresh"));
        let (played, _) = zen.history_snapshot();
        assert_eq!(played.len(), TRACK_LIMIT);
        assert_eq!(played[0], "51");
        assert_eq!(played[99], "new");
        assert!(!zen.accepts(&track("51", "blocked")));
        assert!(zen.accepts(&track("50", "recycled")));

        assert_eq!(zen.forget_oldest(20), 20);
        let (played, _) = zen.history_snapshot();
        assert_eq!(played.len(), 80);
        assert_eq!(played[0], "71");
        assert!(zen.accepts(&track("51", "recycled")));
        assert!(!zen.accepts(&track("71", "blocked")));
    }

    #[test]
    fn recent_artists_block_candidates_across_restarts() {
        let mut zen = Zen::new();
        zen.load_history(vec![], vec!["blocked".into()]);
        zen.begin(&[track("seed", "seed")]);
        zen.enqueue(&[
            candidate(track("1", "blocked")),
            candidate(track("2", "allowed")),
        ]);
        assert_eq!(zen.queue.len(), 1);
        assert_eq!(zen.queue[0].id, "2");
    }

    #[test]
    fn begin_and_stop_wave_preserve_recent_history() {
        let mut zen = Zen::new();
        zen.load_history(vec!["1".into()], vec!["a".into()]);
        zen.record_started(&track("2", "b"));
        assert!(zen.begin(&[track("seed", "seed")]));
        let (played, artists) = zen.history_snapshot();
        assert_eq!(played, vec!["1", "2"]);
        assert!(artists.contains(&"a".to_string()));
        assert!(artists.contains(&"b".to_string()));

        zen.stop_wave();
        let (played, artists) = zen.history_snapshot();
        assert_eq!(played, vec!["1", "2"]);
        assert!(artists.contains(&"a".to_string()));
        assert!(artists.contains(&"b".to_string()));
    }

    #[test]
    fn blocked_by_recent_only_reports_window_blocks() {
        let mut zen = Zen::new();
        zen.load_history(vec!["x".into(), "y".into()], vec!["blocked-artist".into()]);
        assert!(zen.blocked_by_recent(&[candidate(track("x", "fresh-artist"))]));

        // Same id but the artist is blocked too: forgetting tracks will not help.
        assert!(!zen.blocked_by_recent(&[candidate(track("x", "blocked-artist"))]));
        // Candidate outside the window is not reported as blocked.
        assert!(!zen.blocked_by_recent(&[candidate(track("z", "fresh-artist"))]));
    }

    #[test]
    fn enqueue_refills_after_the_queue_advances() {
        let mut zen = Zen::new();
        zen.begin(&[track("seed", "seed")]);
        let first: Vec<Candidate> = (0..20)
            .map(|i| candidate(track(&format!("a{i:02}"), &format!("artist-a{i:02}"))))
            .collect();
        zen.enqueue(&first);
        assert_eq!(zen.queue.len(), QUEUE_TARGET);

        for _ in 0..16 {
            zen.next().unwrap();
        }
        assert_eq!(zen.index, 16);
        assert!(zen.needs_refill());

        let more: Vec<Candidate> = (0..25)
            .map(|i| candidate(track(&format!("b{i:02}"), &format!("artist-b{i:02}"))))
            .collect();
        zen.enqueue(&more);
        assert_eq!(zen.queue.len() - zen.index, QUEUE_TARGET);
        assert_eq!(zen.queue.len(), 36);
    }

    #[test]
    fn merge_queue_keeps_the_play_position() {
        let mut zen = Zen::new();
        zen.begin(&[track("seed", "seed")]);
        zen.enqueue(&[
            candidate(track("1", "a")),
            candidate(track("2", "b")),
            candidate(track("3", "c")),
        ]);
        assert_eq!(zen.next().unwrap().id, "2");
        let mut refreshed = zen.clone();
        refreshed.enqueue(&[
            candidate(track("4", "d")),
            candidate(track("5", "e")),
        ]);
        zen.merge_queue(refreshed, 0);
        assert_eq!(zen.index, 1);
        assert_eq!(zen.current().unwrap().id, "2");
        assert!(zen.queue.len() >= 5);
    }

    #[test]
    fn merge_queue_after_refill_provides_the_waiting_next_track() {
        let mut zen = Zen::new();
        zen.begin(&[track("seed", "seed")]);
        zen.enqueue(&[candidate(track("1", "a"))]);
        assert_eq!(zen.current().unwrap().id, "1");
        assert!(zen.next().is_none());

        let mut refreshed = zen.clone();
        refreshed.enqueue(&[candidate(track("2", "b"))]);
        zen.merge_queue(refreshed, 0);
        assert_eq!(zen.next().unwrap().id, "2");
    }

    #[test]
    fn merge_queue_applies_forgotten_tracks_and_keeps_new_starts() {
        let mut zen = Zen::new();
        zen.load_history((1..=10).map(|i| i.to_string()).collect(), vec![]);
        let mut refreshed = zen.clone();
        assert_eq!(refreshed.forget_oldest(2), 2);
        zen.record_started(&track("new", "fresh"));
        zen.merge_queue(refreshed, 2);
        let (played, _) = zen.history_snapshot();
        assert_eq!(played, vec!["3", "4", "5", "6", "7", "8", "9", "10", "new"]);
    }
}
