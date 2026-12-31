mod app;
mod artwork;
mod input;
mod library;
mod cache;
mod config;
mod likes;
mod model;
mod mpv;
mod sc;
mod theme;
mod ui;
mod util;
mod zen;
mod zen_cache;
mod zen_recent;

use eframe::egui;

fn main() -> eframe::Result<()> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("vlswmplayer")
            .with_fullscreen(true),
        ..Default::default()
    };

    eframe::run_native(
        "vlswmplayer",
        options,
        Box::new(|cc| Ok(Box::new(app::App::new(cc)))),
    )
}
