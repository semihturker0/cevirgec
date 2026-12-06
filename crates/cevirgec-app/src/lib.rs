//! Glue between the Slint UI and `cevirgec-core`.
//!
//! The `.slint` file declares *what* to show; this file answers the questions
//! the UI asks (`Logic.word-at`, `Logic.analyze`). Keep real logic in the
//! core crate: here we only convert types.

slint::include_modules!();

mod demo;

use cevirgec_core::text::word_at;

/// Builds the main window with every callback connected.
///
/// `lang` picks a bundled translation ("tr", "en", ...). Unknown languages
/// fall back to the English source strings.
pub fn build_ui(lang: &str) -> Result<AppWindow, slint::PlatformError> {
    let ui = AppWindow::new()?;

    // Must run AFTER the window exists: before that there is no Slint
    // backend yet and the selection is silently lost (found the hard way).
    // A missing translation is not fatal: the UI simply stays in English.
    if let Err(e) = slint::select_bundled_translation(lang) {
        eprintln!("translation '{lang}' not used: {e}");
    }
    let logic = ui.global::<Logic>();

    logic.on_word_at(|text, offset| {
        let found = usize::try_from(offset).ok().and_then(|o| word_at(&text, o));
        match found {
            Some(range) => Span {
                start: range.start as i32,
                end: range.end as i32,
            },
            None => Span { start: -1, end: -1 },
        }
    });

    logic.on_analyze(|text, start, end| {
        let piece = usize::try_from(start)
            .ok()
            .zip(usize::try_from(end).ok())
            .and_then(|(s, e)| text.get(s..e));
        match piece {
            Some(piece) => demo::analyze(piece),
            None => Analysis::default(),
        }
    });

    Ok(ui)
}

/// The user's language from the environment (`CEVIRGEC_LANG`, then `LANG`),
/// e.g. "tr_TR.UTF-8" -> "tr".
pub fn system_lang() -> String {
    std::env::var("CEVIRGEC_LANG")
        .or_else(|_| std::env::var("LANG"))
        .unwrap_or_default()
        .chars()
        .take_while(|c| c.is_ascii_alphabetic())
        .collect::<String>()
        .to_lowercase()
}
