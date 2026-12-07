// Release builds on Windows open no console window next to the app. Debug
// builds keep it, for `report!` output while developing. Without a console,
// problems go to the log file (see log.rs), and a failed start shows a
// message box.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use std::error::Error;
use std::path::PathBuf;

use cevirgec_app::report;
use cevirgec_core::store::Store;
use slint::ComponentHandle; // brings `run()` into scope

fn main() {
    let dir = data_dir();
    if let Some(dir) = &dir
        && let Err(e) = std::fs::create_dir_all(dir)
            .and_then(|()| cevirgec_app::log::init(&dir.join("cevirgec.log")))
    {
        eprintln!("no log file: {e}");
    }
    std::panic::set_hook(Box::new(|info| fatal(&format!("cevirgec crashed: {info}"))));

    if let Err(e) = run(dir) {
        fatal(&format!("cevirgec could not start: {e}"));
        std::process::exit(1);
    }
}

/// ~/.local/share/cevirgec on Linux, %APPDATA%\cevirgec on Windows,
/// ~/Library/Application Support/cevirgec on macOS.
fn data_dir() -> Option<PathBuf> {
    dirs::data_dir().map(|d| d.join("cevirgec"))
}

fn run(dir: Option<PathBuf>) -> Result<(), Box<dyn Error>> {
    let dir = dir.ok_or("no data directory on this system")?;
    let db = dir.join("cevirgec.db");
    let mut store = Store::open(&db)?;
    // First start, or a new pack version in this release: under a second.
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64);
    cevirgec_app::builtin::install_builtin_packs(&mut store, now);

    // Developers can override the saved provider with CEVIRGEC_AI_*
    // variables; see cevirgec_ai::ProviderConfig::from_env.
    let ai = cevirgec_ai::ProviderConfig::from_env();
    if let Some(cfg) = &ai {
        report!(
            "AI provider from the environment: {} ({})",
            cfg.base_url,
            cfg.model
        );
    }

    let ui = cevirgec_app::build_ui(&cevirgec_app::system_lang(), store, Some(db), ai)?;
    ui.run()?;
    Ok(())
}

/// Logs a problem the app cannot go on after. On Windows it also shows it,
/// since there is no console to read it in.
fn fatal(message: &str) {
    report!("{message}");
    #[cfg(windows)]
    {
        let log = data_dir()
            .map(|d| d.join("cevirgec.log").display().to_string())
            .unwrap_or_default();
        rfd::MessageDialog::new()
            .set_level(rfd::MessageLevel::Error)
            .set_title("cevirgec")
            .set_description(format!("{message}\n\nLog: {log}"))
            .set_buttons(rfd::MessageButtons::Ok)
            .show();
    }
}
