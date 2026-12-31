#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod auth;
mod downloader;
mod i18n;
mod java_runtime;
mod launcher;
mod loaders;
mod models;
mod mods;
mod resource_packs;
mod skin_editor;
mod store;
mod ui;
mod versions;

use std::sync::Arc;
use eframe::egui;

const ICON_PNG: &[u8] = include_bytes!("../assets/vynx_icon.png");

fn log_fatal(msg: &str) {
    let log_path = store::app_data_dir().join("startup-error.log");
    let _ = std::fs::write(&log_path, msg);
    eprintln!("{}", msg);
}

fn load_window_icon() -> Option<Arc<egui::IconData>> {
    let img = image::load_from_memory(ICON_PNG).ok()?.to_rgba8();
    let (width, height) = img.dimensions();
    Some(Arc::new(egui::IconData {
        rgba: img.into_raw(),
        width,
        height,
    }))
}

fn main() {
    std::panic::set_hook(Box::new(|info| {
        log_fatal(&format!("PANIC: {}", info));
    }));

    let mut viewport = egui::ViewportBuilder::default()
        .with_title("Vynx Client")
        .with_decorations(false)
        .with_inner_size([1140.0, 700.0])
        .with_min_inner_size([880.0, 580.0]);

    if let Some(icon) = load_window_icon() {
        viewport = viewport.with_icon(icon);
    }

    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };

    if let Err(err) = eframe::run_native(
        "Vynx Client",
        options,
        Box::new(|cc| Ok(Box::new(ui::VynxClientApp::new(cc)))),
    ) {
        log_fatal(&format!("eframe error: {}", err));
    }
}
