//! The reading page's own text layout (decisions.md, D18).
//!
//! Slint's `TextInput` cannot set the line height, style single words or say
//! which word the mouse is over. So the text is laid out here, with parley:
//! the same engine, version and settings Slint uses, and the same font files,
//! so a line drawn by Slint as a plain `Text` lands exactly where this layout
//! put it. The UI then only draws: the lines, and rectangles for the
//! selection and for words that already have a card. Mouse positions come
//! back here to become text offsets.
//!
//! Everything is in logical pixels, relative to the top left of the text.

use std::cell::RefCell;
use std::ops::Range;

use parley::fontique::Blob;
use parley::{
    Affinity, Alignment, AlignmentOptions, Cursor, FontContext, FontFamily, FontFamilyName, Layout,
    LayoutContext, LineHeight, Selection, StyleProperty,
};

/// The reading font, as embedded in the UI (ui/fonts).
const LITERATA: &[u8] = include_bytes!("../ui/fonts/Literata-Regular.ttf");

thread_local! {
    /// Font database and scratch space: built once (system fonts are
    /// scanned for scripts Literata lacks), used only on the UI thread.
    static CONTEXT: RefCell<(FontContext, LayoutContext<()>)> = RefCell::new({
        let mut fonts = FontContext::new();
        fonts.collection.register_fonts(Blob::new(std::sync::Arc::new(LITERATA)), None);
        (fonts, LayoutContext::new())
    });
}

/// How the text looks.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Style {
    pub font_size: f32,
    /// A multiple of the font size, as CSS's unitless `line-height`.
    pub line_height: f32,
}

/// One line as the UI draws it: `text` in a box at (`x`, `top`) of height
/// `height`, centred vertically (see [`ReaderLayout::lines`]).
#[derive(Debug, Clone, PartialEq)]
pub struct Line {
    pub top: f32,
    pub height: f32,
    pub x: f32,
    /// Byte range in the whole text.
    pub range: Range<usize>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

/// A laid-out text, wrapped at one width.
pub struct ReaderLayout {
    layout: Layout<()>,
    len: usize,
}

impl ReaderLayout {
    pub fn new(text: &str, width: f32, style: Style) -> ReaderLayout {
        let layout = CONTEXT.with(|context| {
            let (fonts, layouts) = &mut *context.borrow_mut();
            // As Slint does it (i-slint-core, textlayout/sharedparley/shaping.rs):
            // no quantising, the family first, then the generic fallbacks.
            let mut builder = layouts.ranged_builder(fonts, text, 1.0, false);
            let families = [
                FontFamilyName::named("Literata"),
                FontFamilyName::Generic(parley::fontique::GenericFamily::Serif),
                FontFamilyName::Generic(parley::fontique::GenericFamily::SansSerif),
            ];
            builder.push_default(FontFamily::List(families[..].into()));
            builder.push_default(StyleProperty::FontSize(style.font_size));
            builder.push_default(StyleProperty::LineHeight(LineHeight::FontSizeRelative(
                style.line_height,
            )));
            let mut layout = builder.build(text);
            layout.break_all_lines(Some(width));
            layout.align(Alignment::Start, AlignmentOptions::default());
            layout
        });
        ReaderLayout {
            layout,
            len: text.len(),
        }
    }

    /// The height of the whole text.
    pub fn height(&self) -> f32 {
        self.layout.height()
    }

    /// The lines whose box overlaps `top..bottom`: only those need drawing.
    /// A line's text is its range, without the line break at its end.
    pub fn lines(&self, top: f32, bottom: f32) -> Vec<Line> {
        self.layout
            .lines()
            .filter_map(|line| {
                let m = line.metrics();
                if m.block_max_coord < top || m.block_min_coord > bottom {
                    return None;
                }
                Some(Line {
                    top: m.block_min_coord,
                    height: m.block_max_coord - m.block_min_coord,
                    x: m.offset,
                    range: line.text_range(),
                })
            })
            .collect()
    }

    /// The text offset nearest to a point (a click, the mouse).
    pub fn offset_at(&self, x: f32, y: f32) -> usize {
        Cursor::from_point(&self.layout, x, y).index().min(self.len)
    }

    /// The rectangles covering `range`, one per line it spans: for the
    /// selection and for marking words.
    pub fn rects(&self, range: Range<usize>) -> Vec<Rect> {
        if range.is_empty() {
            return Vec::new();
        }
        let start = Cursor::from_byte_index(&self.layout, range.start, Affinity::Downstream);
        let end = Cursor::from_byte_index(&self.layout, range.end, Affinity::Upstream);
        Selection::new(start, end)
            .geometry(&self.layout)
            .into_iter()
            .map(|(b, _line)| Rect {
                x: b.x0 as f32,
                y: b.y0 as f32,
                width: (b.x1 - b.x0) as f32,
                height: (b.y1 - b.y0) as f32,
            })
            .collect()
    }

    /// Thin bars under `range`, on the baseline plus a little: for words
    /// that already have a card.
    pub fn underline(&self, range: Range<usize>, thickness: f32) -> Vec<Rect> {
        let font_gap = thickness * 2.0;
        self.rects(range.clone())
            .into_iter()
            .filter_map(|rect| {
                let line = self.layout.lines().find(|l| {
                    let m = l.metrics();
                    rect.y + rect.height / 2.0 >= m.block_min_coord
                        && rect.y + rect.height / 2.0 <= m.block_max_coord
                })?;
                Some(Rect {
                    y: line.metrics().baseline + font_gap,
                    height: thickness,
                    ..rect
                })
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const STYLE: Style = Style {
        font_size: 19.0,
        line_height: 1.6,
    };
    const TEXT: &str = "When several machines must act as one, they first need to agree. \
                        A cluster reaches consensus when a majority of its nodes accept the same value.\n\n\
                        The leader proposes an entry.";

    fn word(text: &str, w: &str) -> Range<usize> {
        let at = text.find(w).unwrap();
        at..at + w.len()
    }

    #[test]
    fn lines_cover_the_text_in_order_and_fit_the_width() {
        let layout = ReaderLayout::new(TEXT, 400.0, STYLE);
        let lines = layout.lines(f32::MIN, f32::MAX);
        assert!(lines.len() >= 4, "{lines:?}");
        assert_eq!(lines[0].range.start, 0);
        assert_eq!(lines.last().unwrap().range.end, TEXT.len());
        for pair in lines.windows(2) {
            assert_eq!(pair[0].range.end, pair[1].range.start);
            assert!(pair[1].top >= pair[0].top + pair[0].height - 0.01);
        }
        // The line height is the one asked for.
        assert!(
            (lines[0].height - 19.0 * 1.6).abs() < 0.5,
            "{}",
            lines[0].height
        );
        // Wider: fewer lines.
        let wide = ReaderLayout::new(TEXT, 900.0, STYLE);
        assert!(wide.lines(f32::MIN, f32::MAX).len() < lines.len());
    }

    #[test]
    fn only_the_lines_in_view_are_given() {
        let layout = ReaderLayout::new(TEXT, 300.0, STYLE);
        let all = layout.lines(f32::MIN, f32::MAX);
        let first = layout.lines(0.0, 1.0);
        assert_eq!(first, all[..1]);
        let below = layout.lines(layout.height() + 10.0, layout.height() + 20.0);
        assert!(below.is_empty());
    }

    #[test]
    fn a_point_on_a_word_gives_an_offset_inside_it() {
        let layout = ReaderLayout::new(TEXT, 400.0, STYLE);
        for w in ["several", "consensus", "majority", "leader"] {
            let range = word(TEXT, w);
            let rects = layout.rects(range.clone());
            assert_eq!(rects.len(), 1, "{w}: {rects:?}");
            let r = rects[0];
            assert!(r.width > 10.0 && r.height > 10.0, "{w}: {r:?}");
            let at = layout.offset_at(r.x + r.width / 2.0, r.y + r.height / 2.0);
            assert!(range.contains(&at), "{w}: {at} not in {range:?}");
        }
    }

    #[test]
    fn a_range_over_a_line_break_gives_a_rect_per_line() {
        let layout = ReaderLayout::new(TEXT, 250.0, STYLE);
        let rects = layout.rects(0..TEXT.find("cluster").unwrap());
        assert!(rects.len() >= 2, "{rects:?}");
        assert!(layout.rects(5..5).is_empty());
    }

    #[test]
    fn underlines_sit_just_under_the_baseline_of_their_word() {
        let layout = ReaderLayout::new(TEXT, 400.0, STYLE);
        let range = word(TEXT, "consensus");
        let bar = layout.underline(range.clone(), 1.5)[0];
        let rect = layout.rects(range)[0];
        assert_eq!((bar.x, bar.width), (rect.x, rect.width));
        assert!(bar.y > rect.y + rect.height / 2.0 && bar.y < rect.y + rect.height);
    }

    #[test]
    fn turkish_and_other_scripts_lay_out_too() {
        let text = "Çevirgeç: şu ığdır öğrenci. Ελληνικά, Русский.";
        let layout = ReaderLayout::new(text, 200.0, STYLE);
        let lines = layout.lines(f32::MIN, f32::MAX);
        assert_eq!(lines.last().unwrap().range.end, text.len());
        let at = layout.offset_at(1.0, 5.0);
        assert!(text.is_char_boundary(at));
    }
}
