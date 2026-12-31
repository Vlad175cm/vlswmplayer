use crate::input::Action;
use crate::model::{self, Model, Msg};
use crate::sc::{self, Track};
use crate::theme;
use crate::zen::{self, Observation, Source, Zen};
use crate::{artwork, cache, config, input, library, likes, mpv, ui, zen_cache, zen_recent};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub struct App {
    pub model: Model,
    pub theme: theme::Watcher,
    pub player: Option<mpv::Player>,
    pub artwork: Option<egui::TextureHandle>,
    pub cfg: config::Config,
    pub ytdlp: Option<PathBuf>,
    pub hostname: String,
    pub search_focus: bool,
    pub last_edit: Option<Instant>,
    pub hits: ui::Hits,
    pub menu_open: bool,
    pub drag_preview: Option<f32>,
    pub dialog: Option<DialogKind>,
    pub dialog_input: String,
    dialog_swallow: bool,
    cache: cache::Cache,
    downloading: HashSet<String>,
    download_serial: u64,
    drag: Option<Drag>,
    swallow_slash: bool,
    zoom_done: bool,
    zen_gen: u64,
    zen_waiting: bool,
    zen_refilling: bool,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum DialogKind {
    ExportLikes,
    ImportLikes,
}

#[derive(Clone, Copy)]
enum Drag {
    Progress(egui::Rect),
    Volume,
}

#[derive(Clone)]
struct ZenAuth {
    cid: Arc<Mutex<String>>,
    refresh_lock: Arc<Mutex<()>>,
}

impl ZenAuth {
    fn new() -> Option<Self> {
        let cid = sc::client_id()?;
        Some(Self {
            cid: Arc::new(Mutex::new(cid)),
            refresh_lock: Arc::new(Mutex::new(())),
        })
    }

    fn current(&self) -> String {
        self.cid.lock().unwrap().clone()
    }

    fn refresh(&self, stale: &str) -> Option<String> {
        let _guard = self.refresh_lock.lock().unwrap();
        let current = self.current();
        if current != stale {
            return Some(current);
        }
        let fresh = sc::fetch_client_id()?;
        *self.cid.lock().unwrap() = fresh.clone();
        Some(fresh)
    }

    fn retry<T>(&self, mut request: impl FnMut(&str) -> Result<T, String>) -> Result<T, String> {
        let cid = self.current();
        retry_on_auth(&cid, &mut request, |stale| self.refresh(stale))
    }
}

fn retry_on_auth<T>(
    cid: &str,
    request: &mut impl FnMut(&str) -> Result<T, String>,
    mut refresh: impl FnMut(&str) -> Option<String>,
) -> Result<T, String> {
    match request(cid) {
        Ok(value) => Ok(value),
        Err(error) if sc::is_auth_error(&error) => {
            let Some(fresh) = refresh(cid) else {
                return Err(error);
            };
            if fresh == cid {
                return Err(error);
            }
            request(&fresh)
        }
        Err(error) => Err(error),
    }
}

// Likes/related stay single-page to keep the first-run request budget at
// 3 requests per seed; uploader tracks are paginated in full via next_href.
const ZEN_RELATED_LIMIT: usize = 50;
const ZEN_LIKES_LIMIT: usize = 50;

const FONT: &[u8] = include_bytes!("../assets/JetBrainsMonoNerdFont-Regular.ttf");

fn install_fonts(cc: &eframe::CreationContext<'_>) {
    let mut fonts = egui::FontDefinitions::default();
    fonts.font_data.insert(
        "jetbrains".to_owned(),
        std::sync::Arc::new(egui::FontData::from_static(FONT)),
    );
    for family in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
        fonts.families.insert(family, vec!["jetbrains".to_owned()]);
    }
    cc.egui_ctx.set_fonts(fonts);

    let mut visuals = egui::Visuals::dark();
    visuals.panel_fill = egui::Color32::BLACK;
    visuals.window_fill = egui::Color32::BLACK;
    visuals.override_text_color = Some(egui::Color32::WHITE);
    cc.egui_ctx.set_visuals(visuals);
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        install_fonts(cc);
        let cfg = config::Config::load(&config::default_path());
        let mut model = Model::new();
        model.query = cfg.last_query.clone();
        zen_recent::remove_legacy();
        let recent = zen_recent::load();
        model.zen.load_history(recent.tracks, recent.artists);

        let player = mpv::Player::new(cfg.volume).ok();
        model.liked = likes::load(&likes::default_path());
        let ytdlp = sc::resolve_ytdlp(None);
        if ytdlp.is_none() {
            model.status = Some("YT-DLP NOT FOUND".to_owned());
        }

        let (tx, rx) = channel();
        let hostname = std::fs::read_to_string("/proc/sys/kernel/hostname")
            .map(|s| s.trim().to_owned())
            .unwrap_or_default();

        let mut app = Self {
            model,
            theme: theme::Watcher::new(),
            player,
            artwork: None,
            cfg,
            ytdlp,
            hostname,
            search_focus: false,
            last_edit: None,
            hits: ui::Hits::default(),
            menu_open: false,
            drag_preview: None,
            dialog: None,
            dialog_input: String::new(),
            dialog_swallow: false,
            cache: cache::Cache::new(),
            downloading: HashSet::new(),
            download_serial: 0,
            drag: None,
            swallow_slash: false,
            zoom_done: false,
            zen_gen: 0,
            zen_waiting: false,
            zen_refilling: false,
            tx,
            rx,
        };
        app.model.set_view(crate::model::View::Zen);
        if app.model.query.chars().count() >= model::MIN_QUERY_LEN {
            app.start_search(&cc.egui_ctx);
        }
        app
    }

    pub fn start_search(&mut self, ctx: &egui::Context) {
        let Some(ytdlp) = self.ytdlp.clone() else {
            self.model.status = Some("YT-DLP NOT FOUND".to_owned());
            return;
        };
        self.model.search_gen += 1;
        let serial = self.model.search_gen;
        let query = self.model.query.clone();
        self.model.searching = true;
        self.model.status = None;
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let result = sc::search_fast(&query, &ytdlp);
            let _ = tx.send(Msg::SearchDone {
                serial,
                result,
            });
            ctx.request_repaint();
        });
    }

    pub fn play_track(&mut self, track: Track, ctx: &egui::Context) {
        if self.player.is_none() {
            match mpv::Player::new(self.cfg.volume) {
                Ok(p) => self.player = Some(p),
                Err(e) => {
                    self.model.status = Some(format!("NO AUDIO: {e}"));
                    return;
                }
            }
        }

        self.download_serial += 1;
        let serial = self.download_serial;
        self.model.download_gen = serial;
        self.model.current = Some(track.clone());
        self.model.status = Some("LOADING".to_owned());
        self.artwork = None;
        if let Some(player) = self.player.as_mut() {
            player.expect_load();
        }

        if let Some(path) = self.cache.get(&track.id) {
            self.model.status = None;
            if let Some(player) = self.player.as_mut() {
                player.load(&path.to_string_lossy());
            }
            self.spawn_artwork(&track, ctx);
            return;
        }

        let Some(ytdlp) = self.ytdlp.clone() else {
            self.model.status = Some("YT-DLP NOT FOUND".to_owned());
            self.spawn_artwork(&track, ctx);
            return;
        };

        self.start_cache_download(&track, &ytdlp, ctx);
        let tx = self.tx.clone();
        let ctx_done = ctx.clone();
        let stream_track = track.clone();
        std::thread::spawn(move || {
            let result = sc::stream_url(&stream_track, &ytdlp)
                .map(|url| (stream_track.clone(), url));
            let _ = tx.send(Msg::StreamReady { serial, result });
            ctx_done.request_repaint();
        });

        self.spawn_artwork(&track, ctx);
    }

    fn spawn_artwork(&self, track: &Track, ctx: &egui::Context) {
        let Some(url) = track.artwork.clone() else { return };
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        let id = track.id.clone();
        std::thread::spawn(move || {
            let result = artwork::fetch(&url).and_then(|bytes| artwork::decode(&bytes));
            let _ = tx.send(Msg::ArtworkDone { id, result });
            ctx.request_repaint();
        });
    }

    fn start_cache_download(&mut self, track: &Track, ytdlp: &PathBuf, ctx: &egui::Context) {
        if !self.downloading.insert(track.id.clone()) {
            return;
        }
        let target = self.cache.path_for(&track.id);
        let url = track.url.clone();
        let id = track.id.clone();
        let ytdlp = ytdlp.clone();
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let result = std::process::Command::new(&ytdlp)
                .args(sc::cache_args(&url, &target))
                .output()
                .map_err(|e| e.to_string())
                .and_then(|out| {
                    if out.status.success() {
                        Ok(())
                    } else {
                        Err(String::from_utf8_lossy(&out.stderr).trim().to_owned())
                    }
                });
            let _ = tx.send(Msg::CacheDone { id, result });
            ctx.request_repaint();
        });
    }

    fn save_zen_recent(&self) {
        let (tracks, artists) = self.model.zen.history_snapshot();
        let _ = zen_recent::save(&zen_recent::Recent { tracks, artists });
    }

    fn play_zen(&mut self, track: Track, ctx: &egui::Context) {
        self.model.source = crate::model::View::Zen;
        self.zen_waiting = false;
        self.model.zen.record_started(&track);
        self.save_zen_recent();
        self.play_track(track, ctx);
    }

    fn zen_start(&mut self, ctx: &egui::Context) {
        if self.model.zen.loading {
            return;
        }
        if self.model.liked.is_empty() {
            self.model.status = Some("LIKE TRACKS FIRST".to_owned());
            return;
        }
        self.zen_gen += 1;
        let serial = self.zen_gen;
        self.zen_waiting = false;
        self.zen_refilling = false;
        self.model.zen.loading = true;
        self.model.zen.error = None;
        self.model.status = Some("TUNING".to_owned());
        let likes = self.model.liked.clone();
        let zen_seed = self.model.zen.clone();
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let Some(auth) = ZenAuth::new() else {
                let _ = tx.send(Msg::ZenReady {
                    serial,
                    liked: likes.clone(),
                    forgotten: 0,
                    result: Err("NO CLIENT ID".to_owned()),
                });
                ctx.request_repaint();
                return;
            };
            let liked = hydrate_likes(&likes, &auth);
            let mut zen = zen_seed;
            if !zen.begin(&liked) {
                let _ = tx.send(Msg::ZenReady {
                    serial,
                    liked,
                    forgotten: 0,
                    result: Err("NO LIKES".to_owned()),
                });
                ctx.request_repaint();
                return;
            }
            let forgotten = fill_zen(&mut zen, &liked, &auth);
            let result = if zen.queue.is_empty() {
                Err("NO TRACKS".to_owned())
            } else {
                Ok(zen)
            };
            let _ = tx.send(Msg::ZenReady {
                serial,
                liked,
                forgotten,
                result,
            });
            ctx.request_repaint();
        });
    }

    fn zen_refill(&mut self, ctx: &egui::Context) {
        if !self.model.zen.active
            || self.zen_refilling
            || self.model.zen.loading
            || !self.model.zen.needs_refill()
        {
            return;
        }
        self.zen_refilling = true;
        let serial = self.zen_gen;
        let likes = self.model.liked.clone();
        let mut zen = self.model.zen.clone();
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let Some(auth) = ZenAuth::new() else {
                let _ = tx.send(Msg::ZenMore {
                    serial,
                    liked: likes.clone(),
                    forgotten: 0,
                    result: Err("NO CLIENT ID".to_owned()),
                });
                ctx.request_repaint();
                return;
            };
            let liked = hydrate_likes(&likes, &auth);
            let forgotten = fill_zen(&mut zen, &liked, &auth);
            let _ = tx.send(Msg::ZenMore {
                serial,
                liked,
                forgotten,
                result: Ok(zen),
            });
            ctx.request_repaint();
        });
    }

    fn zen_advance(&mut self, skip: bool, ctx: &egui::Context) {
        if !self.model.zen.active || self.zen_waiting {
            return;
        }
        let next = if skip {
            self.model.zen.skip()
        } else {
            self.model.zen.next()
        };
        if let Some(track) = next {
            self.zen_waiting = false;
            self.play_zen(track, ctx);
            self.zen_refill(ctx);
        } else {
            self.zen_waiting = true;
            self.model.status = Some("TUNING".to_owned());
            self.zen_refill(ctx);
        }
    }

    pub fn next_and_play(&mut self, ctx: &egui::Context) {
        if self.model.source == crate::model::View::Zen {
            self.zen_advance(false, ctx);
            return;
        }
        if let Some(track) = self.model.next_track() {
            self.play_track(track, ctx);
        }
    }

    pub fn prev_and_play(&mut self, ctx: &egui::Context) {
        if self.model.source == crate::model::View::Zen {
            if let Some(track) = self.model.zen.previous() {
                self.play_zen(track, ctx);
            }
            return;
        }
        if let Some(track) = self.model.prev_track() {
            self.play_track(track, ctx);
        }
    }

    pub fn save_config(&mut self) {
        self.cfg.last_query = self.model.query.clone();
        if let Some(player) = self.player.as_ref() {
            self.cfg.volume = player.volume();
        }
        let _ = self.cfg.save(&config::default_path());
    }


    fn ensure_visible(&mut self) {
        let capacity = self.hits.capacity.max(1);
        self.model.ensure_visible(capacity);
    }

    fn play_selected(&mut self, ctx: &egui::Context) {
        if let Some(track) = self.model.visible().get(self.model.selected).cloned() {
            if self.model.view != crate::model::View::Zen {
                self.zen_gen += 1;
                self.zen_waiting = false;
                self.zen_refilling = false;
                self.model.zen.stop_wave();
            }
            self.model.source = self.model.view;
            self.play_track(track, ctx);
        }
    }

    fn change_volume(&mut self, delta: i32) {
        let current = i32::from(self.cfg.volume) + delta;
        let volume = current.clamp(0, 100) as u8;
        self.cfg.volume = volume;
        if let Some(player) = self.player.as_mut() {
            player.set_volume(volume);
        }
        let _ = self.cfg.save(&config::default_path());
    }

    fn seek_to(&mut self, x: f32, rect: egui::Rect) {
        let Some(player) = self.player.as_ref() else {
            return;
        };
        let duration = player.duration();
        if duration == 0 {
            return;
        }
        let frac = crate::util::fraction_at(x, rect.left(), rect.width());
        let target = (frac * duration as f32) as u64;
        if let Some(player) = self.player.as_mut() {
            player.seek(target);
        }
    }

    fn volume_to(&mut self, x: f32, rect: egui::Rect) {
        let frac = crate::util::fraction_at(x, rect.left(), rect.width());
        let volume = (frac * 100.0).round() as u8;
        self.cfg.volume = volume;
        if let Some(player) = self.player.as_mut() {
            player.set_volume(volume);
        }
    }

    fn run_action(&mut self, action: Action, ctx: &egui::Context) {
        match action {
            Action::PlayPause => {
                if self.model.view == crate::model::View::Zen {
                    if !self.model.zen.active {
                        self.zen_start(ctx);
                    } else if let Some(player) = self.player.as_mut() {
                        player.toggle();
                    }
                } else {
                    match self.player.as_mut() {
                        Some(player) => player.toggle(),
                        None => self.play_selected(ctx),
                    }
                }
            }
            Action::Prev => {
                self.prev_and_play(ctx);
                self.ensure_visible();
            }
            Action::Next => {
                if self.model.source == crate::model::View::Zen {
                    self.zen_advance(true, ctx);
                } else {
                    self.next_and_play(ctx);
                }
                self.ensure_visible();
            }
            Action::SeekBack => {
                if let Some(player) = self.player.as_mut() {
                    let target = player.position().saturating_sub(5);
                    player.seek(target);
                }
            }
            Action::SeekForward => {
                if let Some(player) = self.player.as_mut() {
                    let target = player.position() + 5;
                    player.seek(target);
                }
            }
            Action::VolumeUp => self.change_volume(5),
            Action::VolumeDown => self.change_volume(-5),
            Action::FocusSearch => {
                self.model.set_view(crate::model::View::Search);
                self.search_focus = true;
                self.swallow_slash = true;
            }
            Action::Confirm => {
                self.search_focus = false;
                if self.model.view == crate::model::View::Zen {
                    if self.model.zen.active {
                        if let Some(player) = self.player.as_mut() {
                            player.toggle();
                        }
                    } else {
                        self.zen_start(ctx);
                    }
                } else {
                    self.play_selected(ctx);
                }
            }
            Action::ToggleView => {
                self.model.toggle_view();
                self.ensure_visible();
            }
            Action::ScrollUp => {
                let capacity = self.hits.capacity.max(1);
                self.model.scroll_by(-(capacity as i64), capacity);
            }
            Action::ScrollDown => {
                let capacity = self.hits.capacity.max(1);
                self.model.scroll_by(capacity as i64, capacity);
            }
            Action::Like => {
                if self.model.view == crate::model::View::Zen {
                    self.model.toggle_like_current();
                } else {
                    self.model.toggle_like();
                }
                self.ensure_visible();
                let _ = likes::save(&likes::default_path(), &self.model.liked);
            }
            Action::Quit => {
                self.save_config();
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
        }
    }

    fn handle_input(&mut self, ctx: &egui::Context) {
        let events = ctx.input(|i| i.events.clone());
        for event in events {
            match event {
                egui::Event::Text(text) if self.dialog.is_some() => {
                    if self.dialog_swallow {
                        self.dialog_swallow = false;
                    } else {
                        for ch in text.chars().filter(|c| !c.is_control()) {
                            self.dialog_input.push(ch);
                        }
                    }
                }
                egui::Event::Text(text) if self.search_focus => {
                    let swallow = self.swallow_slash && text == "/";
                    self.swallow_slash = false;
                    if !swallow {
                        for ch in text.chars().filter(|c| !c.is_control()) {
                            self.model.query.push(ch);
                        }
                        self.last_edit = Some(Instant::now());
                    }
                }
                egui::Event::Key {
                    key,
                    pressed: true,
                    modifiers,
                    ..
                } => {
                    if self.dialog.is_some() {
                        match key {
                            egui::Key::Escape => self.cancel_dialog(),
                            egui::Key::Enter => self.confirm_dialog(ctx),
                            egui::Key::Backspace => {
                                self.dialog_input.pop();
                            }
                            _ => {}
                        }
                    } else if self.search_focus {
                        match key {
                            egui::Key::Escape => self.search_focus = false,
                            egui::Key::Backspace => {
                                self.model.query.pop();
                                self.last_edit = Some(Instant::now());
                            }
                            egui::Key::Enter => {
                                self.search_focus = false;
                                self.play_selected(ctx);
                            }
                            _ => {}
                        }
                    } else if key == egui::Key::M {
                        self.menu_open = !self.menu_open;
                    } else if self.menu_open && key == egui::Key::Num1 {
                        self.open_dialog(DialogKind::ExportLikes);
                        self.dialog_swallow = true;
                    } else if self.menu_open && key == egui::Key::Num2 {
                        self.open_dialog(DialogKind::ImportLikes);
                        self.dialog_swallow = true;
                    } else if modifiers.ctrl && modifiers.shift && key == egui::Key::C {
                        match (self.cache.clear(), zen_cache::clear()) {
                            (Ok(_), Ok(_)) => {
                                self.model.status = Some("CACHE CLEARED".to_owned())
                            }
                            (Err(e), _) | (_, Err(e)) => {
                                self.model.status = Some(format!("CACHE: {e}"))
                            }
                        }
                    } else if let Some(action) = input::action_for(key, modifiers.shift) {
                        self.run_action(action, ctx);
                    }
                }
                _ => {}
            }
        }

        let pressed = ctx.input(|i| i.pointer.primary_pressed());
        let released = ctx.input(|i| i.pointer.primary_released());
        let down = ctx.input(|i| i.pointer.primary_down());
        let pos = ctx.input(|i| i.pointer.interact_pos());

        if pressed {
            if let Some(pos) = pos {
                if self.dialog.is_some() {
                    if let Some(rect) = self.hits.dialog_confirm {
                        if rect.contains(pos) {
                            self.confirm_dialog(ctx);
                            return;
                        }
                    }
                    if let Some(rect) = self.hits.dialog_cancel {
                        if rect.contains(pos) {
                            self.cancel_dialog();
                            return;
                        }
                    }
                    return;
                }

                if let Some(rect) = self.hits.menu_button {
                    if rect.contains(pos) {
                        self.menu_open = !self.menu_open;
                        return;
                    }
                }
                if self.menu_open {
                    let items = self.hits.menu_items.clone();
                    for (index, rect) in items.iter().enumerate() {
                        if rect.contains(pos) {
                            self.menu_open = false;
                            match index {
                                0 => self.open_dialog(DialogKind::ExportLikes),
                                1 => self.open_dialog(DialogKind::ImportLikes),
                                _ => {}
                            }
                            return;
                        }
                    }
                    self.menu_open = false;
                }

                for (view, rect) in self.hits.tabs.clone() {
                    if rect.contains(pos) {
                        self.model.set_view(view);
                        self.ensure_visible();
                        return;
                    }
                }
                if let Some(rect) = self.hits.zen_play {
                    if rect.contains(pos) {
                        self.run_action(Action::PlayPause, ctx);
                        return;
                    }
                }
                if let Some(rect) = self.hits.search {
                    if rect.contains(pos) {
                        self.search_focus = true;
                        return;
                    }
                }
                self.search_focus = false;

                if let Some(rect) = self.hits.play {
                    if rect.contains(pos) {
                        self.run_action(Action::PlayPause, ctx);
                        return;
                    }
                }
                if let Some(rect) = self.hits.prev {
                    if rect.contains(pos) {
                        self.run_action(Action::Prev, ctx);
                        return;
                    }
                }
                if let Some(rect) = self.hits.next {
                    if rect.contains(pos) {
                        self.run_action(Action::Next, ctx);
                        return;
                    }
                }
                if let Some(rect) = self.hits.progress {
                    if rect.contains(pos) {
                        self.drag = Some(Drag::Progress(rect));
                        self.drag_preview =
                            Some(crate::util::fraction_at(pos.x, rect.left(), rect.width()));
                        self.seek_to(pos.x, rect);
                        return;
                    }
                }
                if let Some(rect) = self.hits.zen_progress {
                    if rect.contains(pos) {
                        self.drag = Some(Drag::Progress(rect));
                        self.drag_preview =
                            Some(crate::util::fraction_at(pos.x, rect.left(), rect.width()));
                        self.seek_to(pos.x, rect);
                        return;
                    }
                }
                if let Some(rect) = self.hits.volume {
                    if rect.contains(pos) {
                        self.drag = Some(Drag::Volume);
                        self.volume_to(pos.x, rect);
                        return;
                    }
                }
                for (index, rect) in self.hits.rows.clone() {
                    if rect.contains(pos) {
                        self.model.select(index);
                        self.ensure_visible();
                        self.play_selected(ctx);
                        return;
                    }
                }
            }
        }

        let wheel = ctx.input(|i| i.smooth_scroll_delta.y);
        if wheel != 0.0 {
            if let (Some(list), Some(pos)) = (self.hits.list, pos) {
                if list.contains(pos) {
                    let capacity = self.hits.capacity.max(1);
                    let step = if wheel > 0.0 { -3 } else { 3 };
                    self.model.scroll_by(step, capacity);
                }
            }
        }

        if down {
            if let (Some(drag), Some(pos)) = (self.drag, pos) {
                match drag {
                    Drag::Volume => {
                        if let Some(rect) = self.hits.volume {
                            self.volume_to(pos.x, rect);
                        }
                    }
                    Drag::Progress(rect) => {
                        self.drag_preview = Some(crate::util::fraction_at(
                            pos.x,
                            rect.left(),
                            rect.width(),
                        ));
                    }
                }
            }
        }

        if released {
            if let Some(Drag::Progress(rect)) = self.drag {
                if let Some(pos) = pos {
                    self.seek_to(pos.x, rect);
                }
            }
            self.drag_preview = None;
            self.drag = None;
        }
    }

    fn open_dialog(&mut self, kind: DialogKind) {
        self.menu_open = false;
        self.dialog = Some(kind);
        self.dialog_input = "~/vlswmplayer-likes.json".to_owned();
    }

    fn cancel_dialog(&mut self) {
        self.dialog = None;
        self.dialog_input.clear();
    }

    fn confirm_dialog(&mut self, _ctx: &egui::Context) {
        let Some(kind) = self.dialog else { return };
        let raw = self.dialog_input.trim().to_owned();
        self.cancel_dialog();
        if raw.is_empty() {
            return;
        }
        let path = expand_home(&raw);

        match kind {
            DialogKind::ExportLikes => {
                let tracks = self.model.liked.clone();
                self.model.status = Some(
                    match library::export(&path, &tracks) {
                        Ok(()) => "EXPORTED".to_owned(),
                        Err(_) => "EXPORT FAILED".to_owned(),
                    },
                );
            }
            DialogKind::ImportLikes => match library::import(&path) {
                Ok(tracks) => {
                    let added = library::merge(&mut self.model.liked, tracks);
                    let _ = likes::save(&likes::default_path(), &self.model.liked);
                    self.model.status = Some(format!("IMPORTED {added}"));
                }
                Err(_) => self.model.status = Some("IMPORT FAILED".to_owned()),
            },
        }
    }

    fn pump(&mut self, ctx: &egui::Context) {
        let messages: Vec<Msg> = self.rx.try_iter().collect();
        for message in messages {
            match message {
                Msg::StreamReady { serial, result } => {
                    if serial != self.model.download_gen {
                        continue;
                    }
                    match result {
                        Ok((track, url)) => {
                            self.model.current = Some(track);
                            self.model.status = None;
                            if let Some(player) = self.player.as_mut() {
                                player.load(&url);
                            }
                        }
                        Err(_) => {
                            if self.model.source == crate::model::View::Zen {
                                self.model.zen.mark_failed();
                                self.model.status = Some("TRACK UNAVAILABLE".to_owned());
                                if self.model.zen.active && !self.zen_waiting {
                                    self.zen_advance(false, ctx);
                                }
                            } else {
                                self.model.status = Some("TRACK UNAVAILABLE".to_owned());
                                if let Some(next) = self.model.next_track() {
                                    self.play_track(next, ctx);
                                    self.model.status =
                                        Some("TRACK UNAVAILABLE — SKIPPING".to_owned());
                                }
                            }
                        }
                    }
                }
                Msg::CacheDone { id, result } => {
                    self.downloading.remove(&id);
                    if result.is_err() {
                        self.cache.remove(&id);
                    }
                }
                Msg::ZenReady {
                    serial,
                    liked,
                    forgotten,
                    result,
                } => {
                    if serial != self.zen_gen {
                        continue;
                    }
                    self.zen_refilling = false;
                    merge_hydrated_likes(&mut self.model.liked, &liked);
                    let _ = likes::save(&likes::default_path(), &self.model.liked);
                    self.model.zen.loading = false;
                    match result {
                        Ok(zen) => {
                            self.model.zen = zen;
                            self.save_zen_recent();
                            self.zen_waiting = false;
                            if let Some(track) = self.model.zen.current().cloned() {
                                self.play_zen(track, ctx);
                                self.zen_refill(ctx);
                            } else {
                                self.model.zen.active = false;
                                self.model.status = Some("ZEN: NOTHING FOUND".to_owned());
                            }
                        }
                        Err(error) => {
                            if forgotten > 0 {
                                self.model.zen.forget_oldest(forgotten);
                                self.save_zen_recent();
                            }
                            self.model.zen.active = false;
                            self.model.zen.error = Some(error.clone());
                            self.model.status = Some(format!("ZEN: {error}"));
                        }
                    }
                }
                Msg::ZenMore {
                    serial,
                    liked,
                    forgotten,
                    result,
                } => {
                    if serial != self.zen_gen {
                        continue;
                    }
                    self.zen_refilling = false;
                    merge_hydrated_likes(&mut self.model.liked, &liked);
                    let _ = likes::save(&likes::default_path(), &self.model.liked);
                    self.model.zen.loading = false;
                    match result {
                        Ok(zen) => {
                            self.model.zen.merge_queue(zen, forgotten);
                            self.save_zen_recent();
                            if self.zen_waiting {
                                match after_refill(&mut self.model.zen) {
                                    AfterRefill::Play(track) => {
                                        self.zen_waiting = false;
                                        self.play_zen(*track, ctx);
                                        self.zen_refill(ctx);
                                    }
                                    AfterRefill::NoneLeft => {
                                        self.zen_waiting = false;
                                        self.model.zen.active = false;
                                        self.model.zen.error = Some("NOTHING FOUND".to_owned());
                                        self.model.status =
                                            Some("ZEN: NOTHING FOUND".to_owned());
                                    }
                                }
                            }
                        }
                        Err(error) => {
                            if forgotten > 0 {
                                self.model.zen.forget_oldest(forgotten);
                                self.save_zen_recent();
                            }
                            let was_waiting = self.zen_waiting;
                            self.zen_waiting = false;
                            if was_waiting {
                                self.model.zen.active = false;
                            }
                            self.model.zen.error = Some(error.clone());
                            self.model.status = Some(format!("ZEN: {error}"));
                        }
                    }
                }
                other => {
                    let is_artwork = matches!(other, Msg::ArtworkDone { .. });
                    self.model.apply(other);
                    if is_artwork {
                        if let Some(image) = self.model.pending_artwork.take() {
                            self.artwork = Some(ctx.load_texture(
                                "artwork",
                                image,
                                egui::TextureOptions::LINEAR,
                            ));
                        }
                    }
                }
            }
        }
    }
}

impl eframe::App for App {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if !self.zoom_done {
            ctx.set_zoom_factor(self.cfg.scale);
            self.zoom_done = true;
        }
        self.theme.poll();
        self.handle_input(ctx);
        self.pump(ctx);

        if let Some(player) = self.player.as_mut() {
            if player.take_failed() {
                if let Some(track) = self.model.current.clone() {
                    self.cache.remove(&track.id);
                }
                self.model.status = Some("TRACK UNAVAILABLE".to_owned());
                if self.model.source == crate::model::View::Zen {
                    self.model.zen.mark_failed();
                    if self.model.zen.active && !self.zen_waiting {
                        self.zen_advance(false, ctx);
                    }
                } else {
                    self.next_and_play(ctx);
                }
            } else if player.finished() {
                if self.model.source == crate::model::View::Zen {
                    if self.model.zen.active && !self.zen_waiting {
                        self.zen_advance(false, ctx);
                    }
                } else {
                    self.next_and_play(ctx);
                }
            }
        }

        if self.search_focus && !self.model.searching {
            if let Some(edited) = self.last_edit {
                let elapsed = edited.elapsed().as_millis() as u64;
                if model::should_search(elapsed, self.model.query.chars().count()) {
                    self.last_edit = None;
                    self.start_search(ctx);
                }
            }
        }

        ctx.request_repaint_after(Duration::from_millis(200));
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        ui::draw(self, ui);
    }

    fn on_exit(&mut self) {
        if let Some(player) = self.player.as_mut() {
            player.quit();
        }
        self.save_config();
    }
}

fn expand_home(path: &str) -> std::path::PathBuf {
    if let Some(rest) = path.strip_prefix("~/") {
        if let Some(home) = std::env::var_os("HOME") {
            return std::path::PathBuf::from(home).join(rest);
        }
    }
    std::path::PathBuf::from(path)
}

fn merge_hydrated_likes(current: &mut [Track], hydrated: &[Track]) {
    let by_id: HashMap<&str, &Track> = hydrated
        .iter()
        .map(|track| (track.id.as_str(), track))
        .collect();
    for track in current {
        let Some(full) = by_id.get(track.id.as_str()) else {
            continue;
        };
        if track.uploader_id.is_empty() {
            track.uploader_id = full.uploader_id.clone();
        }
        if track.artist_key.is_empty() {
            track.artist_key = full.artist_key.clone();
        }
        if track.genre.is_empty() {
            track.genre = full.genre.clone();
        }
        if track.tags.is_empty() {
            track.tags = full.tags.clone();
        }
        if track.media.is_empty() {
            track.media = full.media.clone();
        }
        if track.track_authorization.is_empty() {
            track.track_authorization = full.track_authorization.clone();
        }
    }
}

fn hydrate_likes(likes: &[Track], auth: &ZenAuth) -> Vec<Track> {
    let ids: Vec<String> = likes
        .iter()
        .filter(|track| {
            (track.uploader_id.is_empty() || track.artist_key.is_empty())
                && !track.id.is_empty()
        })
        .map(|track| track.id.clone())
        .collect();
    if ids.is_empty() {
        return likes.to_vec();
    }
    let Ok(full) = auth.retry(|cid| sc::api_tracks(&ids, cid)) else {
        return likes.to_vec();
    };
    let mut out = likes.to_vec();
    merge_hydrated_likes(&mut out, &full);
    out
}

fn fetch_seed_observations(seeds: &[Track], auth: &ZenAuth) -> Vec<Observation> {
    const MAX_SEEDS_PER_BATCH: usize = 5;
    let mut observations = Vec::new();
    for batch in seeds.chunks(MAX_SEEDS_PER_BATCH) {
        let batch_results: Vec<(String, Source, Result<Vec<Track>, String>)> =
            std::thread::scope(|scope| {
                let mut handles = Vec::new();
                for seed in batch {
                    let seed_id = seed.id.clone();
                    let uploader_id = seed.uploader_id.clone();
                    for source in [Source::Related, Source::Likes, Source::Tracks] {
                        let seed_id = seed_id.clone();
                        let uploader_id = uploader_id.clone();
                        let auth = auth.clone();
                        handles.push(scope.spawn(move || {
                            let result = match source {
                                Source::Related => zen_cache::get_or_fetch(
                                    Source::Related,
                                    &seed_id,
                                    || {
                                        auth.retry(|cid| {
                                            sc::related_json(&seed_id, cid, ZEN_RELATED_LIMIT)
                                        })
                                    },
                                )
                                .and_then(|body| sc::parse_api_search(&body)),
                                Source::Likes => {
                                    if uploader_id.is_empty() {
                                        Ok(Vec::new())
                                    } else {
                                        zen_cache::get_or_fetch(Source::Likes, &uploader_id, || {
                                            auth.retry(|cid| {
                                                sc::user_likes_json(
                                                    &uploader_id,
                                                    cid,
                                                    ZEN_LIKES_LIMIT,
                                                )
                                            })
                                        })
                                        .and_then(|body| sc::parse_user_likes(&body))
                                    }
                                }
                                Source::Tracks => {
                                    if uploader_id.is_empty() {
                                        Ok(Vec::new())
                                    } else {
                                        zen_cache::get_or_fetch(Source::Tracks, &uploader_id, || {
                                            auth.retry(|cid| {
                                                sc::user_tracks_json_all(&uploader_id, cid)
                                            })
                                        })
                                        .and_then(|body| sc::parse_user_tracks(&body))
                                    }
                                }
                            };
                            (seed_id, source, result)
                        }));
                    }
                }
                handles
                    .into_iter()
                    .filter_map(|handle| handle.join().ok())
                    .collect()
            });
        for (seed_id, source, result) in batch_results {
            if let Ok(tracks) = result
                && !tracks.is_empty()
            {
                observations.push(Observation {
                    seed_id,
                    source,
                    tracks,
                });
            }
        }
    }
    observations
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct FillOutcome {
    added: usize,
    blocked_recent: bool,
}

#[derive(Debug, PartialEq, Eq)]
enum AfterRefill {
    Play(Box<Track>),
    NoneLeft,
}

fn after_refill(zen: &mut Zen) -> AfterRefill {
    match zen.next() {
        Some(track) => AfterRefill::Play(Box::new(track)),
        None => AfterRefill::NoneLeft,
    }
}

fn fill_pass<F>(zen: &mut Zen, likes: &[Track], mut fetch: F) -> FillOutcome
where
    F: FnMut(&[Track]) -> Vec<Observation>,
{
    let mut seeds: Vec<Track> = Vec::new();
    let mut seen_seeds: HashSet<String> = HashSet::new();
    let mut observations: Vec<Observation> = Vec::new();
    let mut added = 0;
    let mut blocked_recent = false;

    for chunk in likes.chunks(10) {
        if zen.queue.len().saturating_sub(zen.index) >= zen::QUEUE_TARGET {
            break;
        }
        let mut new_seeds = Vec::new();
        for track in chunk {
            if track.id.is_empty() || !seen_seeds.insert(track.id.clone()) {
                continue;
            }
            new_seeds.push(track.clone());
        }
        if new_seeds.is_empty() {
            continue;
        }
        seeds.extend(new_seeds.iter().cloned());
        observations.extend(fetch(&new_seeds));
        let candidates = zen::aggregate(&seeds, &observations);
        if zen.blocked_by_recent(&candidates) {
            blocked_recent = true;
        }
        let before = zen.queue.len();
        zen.enqueue(&candidates);
        added += zen.queue.len() - before;
    }
    FillOutcome {
        added,
        blocked_recent,
    }
}

fn fill_zen_with<F>(zen: &mut Zen, likes: &[Track], mut fetch: F) -> usize
where
    F: FnMut(&[Track]) -> Vec<Observation>,
{
    let mut outcome = fill_pass(zen, likes, &mut fetch);
    let mut forgotten = 0;
    while zen.queue.len().saturating_sub(zen.index) < zen::QUEUE_TARGET && outcome.blocked_recent {
        let snapshot = zen.history_snapshot();
        let mut pending = 0;
        loop {
            let removed = zen.forget_oldest(20);
            if removed == 0 {
                zen.load_history(snapshot.0, snapshot.1);
                return forgotten;
            }
            pending += removed;
            let next = fill_pass(zen, likes, &mut fetch);
            if next.added > 0 {
                forgotten += pending;
                outcome = next;
                break;
            }
            if !next.blocked_recent {
                zen.load_history(snapshot.0, snapshot.1);
                return forgotten;
            }
        }
    }
    forgotten
}

fn fill_zen(zen: &mut Zen, likes: &[Track], auth: &ZenAuth) -> usize {
    fill_zen_with(zen, likes, |seeds| fetch_seed_observations(seeds, auth))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_track(id: &str, artist: &str) -> Track {
        Track {
            id: id.into(),
            title: format!("title {id}"),
            artist: artist.into(),
            artist_key: artist.into(),
            uploader_id: format!("uploader-{artist}"),
            duration: 180,
            url: format!("https://soundcloud.com/{artist}/{id}"),
            media: vec![sc::Transcoding {
                url: "u".into(),
                preset: "aac_160k".into(),
                protocol: "hls".into(),
            }],
            ..Default::default()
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
    fn retry_on_auth_refreshes_once_and_retries_the_request() {
        let mut seen = Vec::new();
        let mut refreshes = 0;
        let result = retry_on_auth(
            "old-id",
            &mut |cid| {
                seen.push(cid.to_owned());
                if cid == "old-id" {
                    Err("http status: 401".to_owned())
                } else {
                    Ok("body".to_owned())
                }
            },
            |stale| {
                refreshes += 1;
                assert_eq!(stale, "old-id");
                Some("new-id".to_owned())
            },
        )
        .unwrap();
        assert_eq!(result, "body");
        assert_eq!(seen, vec!["old-id".to_owned(), "new-id".to_owned()]);
        assert_eq!(refreshes, 1);

        let mut refreshes = 0;
        let error = retry_on_auth::<String>(
            "id",
            &mut |_| Err("timeout".to_owned()),
            |_| {
                refreshes += 1;
                Some("other".to_owned())
            },
        )
        .unwrap_err();
        assert_eq!(error, "timeout");
        assert_eq!(refreshes, 0);
    }

    #[test]
    fn merge_hydrated_likes_preserves_concurrent_changes() {
        let mut existing = test_track("1", "uploader-name");
        existing.uploader_id.clear();
        existing.artist_key.clear();
        let added_while_working = test_track("new", "new-artist");
        let mut current = vec![existing, added_while_working.clone()];

        let mut hydrated = test_track("1", "uploader-name");
        hydrated.uploader_id = "42".into();
        hydrated.artist_key = "Normalized".into();
        hydrated.genre = "Ambient".into();
        let unliked_while_working = test_track("removed", "removed-artist");

        merge_hydrated_likes(&mut current, &[hydrated, unliked_while_working]);
        assert_eq!(
            current.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(),
            vec!["1", "new"]
        );
        assert_eq!(current[0].uploader_id, "42");
        assert_eq!(current[0].artist_key, "Normalized");
        assert_eq!(current[0].genre, "Ambient");
        assert_eq!(current[1].id, added_while_working.id);
    }

    #[test]
    fn after_refill_reports_next_track_or_exhaustion() {
        let mut zen = Zen::new();
        zen.begin(&[test_track("seed", "seed")]);
        // Fill the queue directly so the test only exercises waiting/advance.
        zen.queue.push(test_track("1", "a"));
        zen.queue.push(test_track("2", "b"));
        assert_eq!(
            after_refill(&mut zen),
            AfterRefill::Play(Box::new(test_track("2", "b")))
        );
        assert_eq!(after_refill(&mut zen), AfterRefill::NoneLeft);
    }

    #[test]
    fn fill_zen_does_not_forget_history_without_candidates() {
        let mut zen = Zen::new();
        let history: Vec<String> = (0..100).map(|i| format!("old{i}")).collect();
        zen.load_history(history.clone(), vec!["old-artist".into()]);
        let likes = vec![test_track("seed", "seed")];
        assert!(zen.begin(&likes));

        let forgotten = fill_zen_with(&mut zen, &likes, |_| Vec::new());
        assert_eq!(forgotten, 0);
        assert_eq!(zen.history_snapshot().0, history);
        assert!(zen.queue.is_empty());
    }

    #[test]
    fn fill_zen_forgets_window_only_when_blocked_candidates_unlock() {
        let mut zen = Zen::new();
        let mut history = vec!["blocked".to_owned()];
        history.extend((0..24).map(|i| format!("old{i}")));
        zen.load_history(history, vec![]);
        let likes = vec![test_track("seed", "seed")];
        assert!(zen.begin(&likes));

        let forgotten = fill_zen_with(&mut zen, &likes, |seeds| {
            let seed_id = seeds[0].id.clone();
            vec![
                observation(
                    &seed_id,
                    Source::Related,
                    vec![test_track("blocked", "other")],
                ),
                observation(&seed_id, Source::Likes, vec![test_track("blocked", "other")]),
            ]
        });
        assert_eq!(forgotten, 20);
        assert_eq!(zen.queue.len(), 1);
        assert_eq!(zen.queue[0].id, "blocked");
        let (tracks, _) = zen.history_snapshot();
        assert_eq!(tracks.len(), 5);
        assert!(!tracks.iter().any(|id| id == "blocked"));
    }

    #[test]
    fn fill_zen_forgets_past_first_chunk_for_a_recently_blocked_candidate() {
        let mut zen = Zen::new();
        let mut history: Vec<String> = (0..25).map(|i| format!("old{i}")).collect();
        history.push("blocked".to_owned());
        zen.load_history(history, vec![]);
        let likes = vec![test_track("seed", "seed")];
        assert!(zen.begin(&likes));

        let forgotten = fill_zen_with(&mut zen, &likes, |seeds| {
            let seed_id = seeds[0].id.clone();
            vec![
                observation(
                    &seed_id,
                    Source::Related,
                    vec![test_track("blocked", "other")],
                ),
                observation(&seed_id, Source::Likes, vec![test_track("blocked", "other")]),
            ]
        });
        assert_eq!(forgotten, 26);
        assert_eq!(zen.queue.len(), 1);
        assert_eq!(zen.queue[0].id, "blocked");
        assert!(zen.history_snapshot().0.is_empty());
    }

    #[test]
    fn fill_zen_rolls_back_when_blocked_candidate_is_no_longer_relevant() {
        let mut zen = Zen::new();
        let mut history: Vec<String> = (0..25).map(|i| format!("old{i}")).collect();
        history.push("blocked".to_owned());
        zen.load_history(history.clone(), vec![]);
        let likes = vec![test_track("seed", "seed")];
        assert!(zen.begin(&likes));

        let mut call = 0;
        let forgotten = fill_zen_with(&mut zen, &likes, |seeds| {
            call += 1;
            if call > 1 {
                return Vec::new();
            }
            let seed_id = seeds[0].id.clone();
            vec![
                observation(
                    &seed_id,
                    Source::Related,
                    vec![test_track("blocked", "other")],
                ),
                observation(&seed_id, Source::Likes, vec![test_track("blocked", "other")]),
            ]
        });
        assert_eq!(forgotten, 0);
        assert_eq!(zen.history_snapshot().0, history);
        assert!(zen.queue.is_empty());
    }

    #[test]
    fn fill_pass_expands_older_likes_when_first_ten_are_not_enough() {
        let likes: Vec<Track> = (0..12)
            .map(|i| test_track(&format!("like{i}"), &format!("artist-l{i}")))
            .collect();
        let mut zen = Zen::new();
        assert!(zen.begin(&likes));
        let mut calls = Vec::new();
        let outcome = fill_pass(&mut zen, &likes, |seeds| {
            calls.push(seeds.iter().map(|track| track.id.clone()).collect::<Vec<_>>());
            if seeds.iter().any(|track| track.id == "like10") {
                vec![
                    observation(
                        "like10",
                        Source::Related,
                        vec![test_track("cand", "cand-artist")],
                    ),
                    observation(
                        "like10",
                        Source::Likes,
                        vec![test_track("cand", "cand-artist")],
                    ),
                ]
            } else {
                Vec::new()
            }
        });
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].len(), 10);
        assert_eq!(calls[1], vec!["like10".to_owned(), "like11".to_owned()]);
        assert_eq!(outcome.added, 1);
        assert!(!outcome.blocked_recent);
        assert_eq!(zen.queue[0].id, "cand");
    }

    #[test]
    #[ignore]
    fn manual_zen_queue() {
        let saved = likes::load(&likes::default_path());
        let auth = ZenAuth::new().expect("client id");
        let liked = hydrate_likes(&saved, &auth);
        let with_uploader = liked
            .iter()
            .filter(|track| !track.uploader_id.is_empty())
            .count();
        eprintln!("likes={} with_uploader={}", liked.len(), with_uploader);

        let mut zen = Zen::new();
        assert!(zen.begin(&liked));
        let forgotten = fill_zen(&mut zen, &liked, &auth);
        eprintln!("queue={} forgotten={}", zen.queue.len(), forgotten);
        for track in zen.queue.iter().take(10) {
            eprintln!("{} | {} | {}", track.artist, track.title, track.uploader_id);
        }
        assert!(!zen.queue.is_empty());
    }
}

