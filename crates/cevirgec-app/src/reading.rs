//! The reading page's text: laid out in Rust ([`crate::reader_layout`]),
//! drawn by the UI. The UI asks through pure callbacks (lines in view,
//! rectangles of a range, the offset under the mouse) inside its bindings,
//! so Slint calls them again by itself when the text, the width, the scroll
//! position or the selection changes. The layout is kept between calls and
//! made again only for another text or width.

use std::cell::RefCell;
use std::ops::Range;
use std::rc::Rc;

use cevirgec_core::card::lemma_key;
use cevirgec_core::text::words;
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use crate::reader_layout::{ReaderLayout, Rect, Style};
use crate::{App, AppWindow, Logic, ReaderBox, ReaderLine, to_usize};

/// The reading text's look. Line height is what TextInput could not do.
const STYLE: Style = Style {
    font_size: 19.0,
    line_height: 1.65,
};

/// Thickness of the line under words that already have a card.
const MARK_THICKNESS: f32 = 2.0;

/// What the marked words depend on: the card count (it changes when a card
/// is added or deleted) and the language pair.
type MarksKey = (i32, String, String);

/// The layout of the text on screen, and the words marked in it.
#[derive(Default)]
pub(crate) struct ReaderCache {
    text: SharedString,
    width: f32,
    layout: Option<ReaderLayout>,
    /// Ranges of words with a card, for (card count, language pair).
    marks: Option<(MarksKey, Vec<Range<usize>>)>,
}

impl ReaderCache {
    /// The layout of `text` at `width`, made if needed.
    fn layout(&mut self, text: &SharedString, width: f32) -> &ReaderLayout {
        // Same string object (the usual case) or same contents.
        let same_text = self.text.as_str().as_ptr() == text.as_str().as_ptr()
            && self.text.len() == text.len()
            || self.text == *text;
        if !same_text {
            self.marks = None;
        }
        if self.layout.is_none() || !same_text || (self.width - width).abs() > 0.25 {
            self.layout = Some(ReaderLayout::new(text, width.max(1.0), STYLE));
            self.text = text.clone();
            self.width = width;
        }
        self.layout.as_ref().expect("just made")
    }
}

pub(crate) fn wire(ui: &AppWindow, app: &Rc<App>) {
    let logic = ui.global::<Logic>();
    let cache = Rc::new(RefCell::new(ReaderCache::default()));

    logic.on_reader_height({
        let cache = cache.clone();
        move |text, width| cache.borrow_mut().layout(&text, width).height()
    });

    logic.on_reader_lines({
        let cache = cache.clone();
        move |text, width, top, bottom| {
            let mut cache = cache.borrow_mut();
            let lines: Vec<ReaderLine> = cache
                .layout(&text, width)
                .lines(top, bottom)
                .into_iter()
                .map(|line| ReaderLine {
                    top: line.top,
                    height: line.height,
                    x: line.x,
                    text: text
                        .get(line.range)
                        .unwrap_or_default()
                        .trim_end_matches(['\n', '\r'])
                        .into(),
                })
                .collect();
            ModelRc::new(VecModel::from(lines))
        }
    });

    logic.on_reader_rects({
        let cache = cache.clone();
        move |text, width, start, end| {
            let range = to_usize(start.min(end)).zip(to_usize(start.max(end)));
            let rects = match range {
                Some((s, e)) if e <= text.len() => {
                    cache.borrow_mut().layout(&text, width).rects(s..e)
                }
                _ => Vec::new(),
            };
            boxes(rects)
        }
    });

    logic.on_reader_marks({
        let (cache, app) = (cache.clone(), app.clone());
        move |text, width, top, bottom, card_count| {
            let mut cache = cache.borrow_mut();
            cache.layout(&text, width);
            let languages = app.languages.borrow();
            let key = (
                card_count,
                languages.source.clone(),
                languages.target.clone(),
            );
            if cache.marks.as_ref().is_none_or(|(k, _)| *k != key) {
                let ranges = marked_words(&app, &text);
                cache.marks = Some((key, ranges));
            }
            let (Some(layout), Some((_, ranges))) = (&cache.layout, &cache.marks) else {
                return boxes(Vec::new());
            };
            let lines = layout.lines(top, bottom);
            let visible = lines
                .first()
                .zip(lines.last())
                .map(|(a, b)| a.range.start..b.range.end);
            let Some(visible) = visible else {
                return boxes(Vec::new());
            };
            let bars = ranges
                .iter()
                .filter(|r| r.end > visible.start && r.start < visible.end)
                .flat_map(|r| layout.underline(r.clone(), MARK_THICKNESS))
                .collect();
            boxes(bars)
        }
    });

    logic.on_selected_text(|text, start, end| {
        to_usize(start.min(end))
            .zip(to_usize(start.max(end)))
            .and_then(|(s, e)| text.get(s..e))
            .unwrap_or_default()
            .into()
    });

    logic.on_reader_offset({
        let cache = cache.clone();
        move |text, width, x, y| {
            let offset = cache.borrow_mut().layout(&text, width).offset_at(x, y);
            i32::try_from(offset).unwrap_or(i32::MAX)
        }
    });
}

/// The words of `text` that already have a live card in the open text's
/// language pair, by term or lemma. Inflected forms ("ran" for a "run"
/// card) are not found: that needs a lemmatiser.
fn marked_words(app: &App, text: &str) -> Vec<Range<usize>> {
    let languages = app.languages.borrow();
    let cards = match app.store.borrow().list_cards() {
        Ok(cards) => cards,
        Err(e) => {
            report!("could not list cards to mark words: {e}");
            return Vec::new();
        }
    };
    let source = languages.source.as_str();
    let keys: std::collections::HashSet<String> = cards
        .iter()
        .filter(|c| c.source_lang == source && c.target_lang == languages.target)
        .flat_map(|c| [lemma_key(&c.term, source), lemma_key(&c.lemma, source)])
        .collect();
    if keys.is_empty() {
        return Vec::new();
    }
    words(text)
        .filter(|r| keys.contains(&lemma_key(&text[r.clone()], source)))
        .collect()
}

fn boxes(rects: Vec<Rect>) -> ModelRc<ReaderBox> {
    let boxes: Vec<ReaderBox> = rects
        .into_iter()
        .map(|r| ReaderBox {
            x: r.x,
            y: r.y,
            width: r.width,
            height: r.height,
        })
        .collect();
    ModelRc::new(VecModel::from(boxes))
}
