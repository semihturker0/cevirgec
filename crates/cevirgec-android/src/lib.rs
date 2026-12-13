//! The Android app: Android starts it by loading this library and calling
//! `android_main` on a thread of its own. Everything else is the shared app
//! (`cevirgec_app::open_app`); only where the data lives differs.
//!
//! Build: `cargo apk2 build -p cevirgec-android` (see README, Android).

#[cfg(target_os = "android")]
#[unsafe(no_mangle)]
fn android_main(app: slint::android::AndroidApp) {
    use slint::ComponentHandle; // brings `run()` into scope

    // The app's private folder (/data/data/<package>/files): no permission
    // needed, removed with the app.
    let dir = app.internal_data_path();
    if let Err(e) = slint::android::init(app) {
        eprintln!("cevirgec: no Android backend: {e}");
        return;
    }
    let Some(dir) = dir else {
        eprintln!("cevirgec: no data folder");
        return;
    };
    if let Err(e) = std::fs::create_dir_all(&dir)
        .and_then(|()| cevirgec_app::log::init(&dir.join("cevirgec.log")))
    {
        eprintln!("cevirgec: no log file: {e}");
    }
    let started = cevirgec_app::open_app(&dir).and_then(|ui| Ok(ui.run()?));
    if let Err(e) = started {
        cevirgec_app::report!("cevirgec could not start: {e}");
    }
}
