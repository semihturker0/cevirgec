use std::error::Error;

use cevirgec_core::store::Store;
use slint::ComponentHandle; // brings `run()` into scope

fn main() -> Result<(), Box<dyn Error>> {
    // ~/.local/share/cevirgec on Linux, %APPDATA%\cevirgec on Windows,
    // ~/Library/Application Support/cevirgec on macOS.
    let dir = dirs::data_dir()
        .ok_or("no data directory on this system")?
        .join("cevirgec");
    std::fs::create_dir_all(&dir)?;
    let store = Store::open(&dir.join("cevirgec.db"))?;

    // AI provider from environment variables until there is a settings
    // screen; see cevirgec_ai::ProviderConfig::from_env.
    let ai = cevirgec_ai::ProviderConfig::from_env();
    match &ai {
        Some(cfg) => eprintln!("AI provider: {} ({})", cfg.base_url, cfg.model),
        None => eprintln!("AI provider: off (set CEVIRGEC_AI_MODEL to turn it on)"),
    }

    let ui = cevirgec_app::build_ui(&cevirgec_app::system_lang(), store, ai)?;
    ui.run()?;
    Ok(())
}
