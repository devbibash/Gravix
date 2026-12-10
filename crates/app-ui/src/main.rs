#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod browser_link;
mod fonts;
mod format;
mod i18n;
mod icons;
mod state;
mod theme;
mod widgets;

use app::GravixApp;
use directories::{ProjectDirs, UserDirs};
use gravix_core_engine::{DownloadEngine, HybridKeyPair, MultiChunkConfig};
use gravix_net_bind::{AdapterMonitor, ProbeConfig};
use gravix_storage::Database;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tracing_subscriber::EnvFilter;

/// Decodes an embedded PNG into straight (unpremultiplied) RGBA8 pixels.
pub(crate) fn decode_png_rgba(bytes: &[u8]) -> Option<(Vec<u8>, u32, u32)> {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::ALPHA);
    let mut reader = decoder.read_info().ok()?;
    let mut buf = vec![0u8; reader.output_buffer_size()?];
    let info = reader.next_frame(&mut buf).ok()?;
    buf.truncate(info.buffer_size());
    Some((buf, info.width, info.height))
}

fn load_app_icon() -> Option<egui::IconData> {
    let (rgba, width, height) = decode_png_rgba(include_bytes!("../../../assets/app-logo.png"))?;
    Some(egui::IconData {
        rgba,
        width,
        height,
    })
}

fn default_data_dir() -> PathBuf {
    if let Some(dirs) = ProjectDirs::from("io", "gravix", "GravixDownloader") {
        dirs.data_local_dir().to_path_buf()
    } else {
        PathBuf::from(".")
    }
}

fn default_download_dir() -> PathBuf {
    UserDirs::new()
        .and_then(|u| u.download_dir().map(|p| p.to_path_buf()))
        .or_else(|| std::env::current_dir().ok())
        .unwrap_or_else(|| PathBuf::from("."))
}

fn main() -> eframe::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("warn")),
        )
        .init();

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("failed to start Tokio runtime");

    let data_dir = default_data_dir();
    // Release builds have no console, so a panic would vanish without this.
    let crash_log = data_dir.join("crash.log");
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let bt = std::backtrace::Backtrace::force_capture();
        let _ = std::fs::write(&crash_log, format!("{info}\n\n{bt}"));
        default_hook(info);
    }));
    let db = Database::open(data_dir.join("gravix.db")).expect("failed to open Gravix database");
    let vault_key = HybridKeyPair::load_or_generate(data_dir.join("vault.gxkey"))
        .expect("failed to initialize post-quantum hybrid vault key");
    let engine = DownloadEngine::with_config_and_vault(db, MultiChunkConfig::default(), vault_key);

    let monitor = rt.block_on(async {
        AdapterMonitor::start(Duration::from_secs(5), ProbeConfig::default(), false)
    });

    let mut viewport = egui::ViewportBuilder::default()
        .with_title("Gravix Downloader")
        // The app header doubles as the title bar (drag, double-click, window buttons).
        .with_decorations(false)
        .with_inner_size([1180.0, 740.0])
        .with_min_inner_size([860.0, 540.0]);
    if let Some(icon) = load_app_icon() {
        viewport = viewport.with_icon(Arc::new(icon));
    }

    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };

    let rt_handle = rt.handle().clone();
    let default_dir = default_download_dir();
    rt.spawn(browser_link::serve(engine.clone(), default_dir.clone()));

    eframe::run_native(
        "Gravix Downloader",
        options,
        Box::new(move |cc| {
            fonts::install_ui_fonts(&cc.egui_ctx);
            Ok(Box::new(GravixApp::new(
                rt_handle,
                engine,
                monitor,
                default_dir,
            )))
        }),
    )
}
