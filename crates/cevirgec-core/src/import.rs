//! Turning files and pasted text into readable documents.
//!
//! Subtitles (SRT, WebVTT) lose their numbers, timestamps and tags and become
//! flowing paragraphs. Plain text keeps its paragraphs, but lines broken in
//! the middle of a sentence (typical when copying from a PDF) are joined.
//! Everything here is pure: no files, no clock.

/// Longest document we accept, in bytes. A long book chapter fits easily;
/// beyond this the reading view would get slow.
pub const MAX_TEXT_BYTES: usize = 400_000;

/// What kind of text came in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Plain,
    Srt,
    Vtt,
}

/// Why a text could not be imported.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImportError {
    /// Nothing readable left after cleaning.
    Empty,
    /// Over `MAX_TEXT_BYTES`.
    TooLarge,
    /// Not UTF-8 (for example an old Windows-1254 subtitle file).
    NotUtf8,
}

impl ImportError {
    pub fn code(self) -> &'static str {
        match self {
            ImportError::Empty => "empty",
            ImportError::TooLarge => "too_large",
            ImportError::NotUtf8 => "not_utf8",
        }
    }
}

/// A cleaned document, ready to save.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Imported {
    pub title: String,
    pub text: String,
}

/// Decodes a file's bytes. Only UTF-8 (with or without a BOM) is accepted:
/// guessing an 8-bit encoding wrongly would turn every "ş" into garbage
/// without any error.
pub fn decode(bytes: &[u8]) -> Result<&str, ImportError> {
    let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
    std::str::from_utf8(bytes).map_err(|_| ImportError::NotUtf8)
}

/// Guesses the format from the file name, then from the content.
pub fn detect_format(file_name: Option<&str>, text: &str) -> Format {
    let ext = file_name
        .and_then(|n| n.rsplit_once('.'))
        .map(|(_, ext)| ext.to_ascii_lowercase());
    match ext.as_deref() {
        Some("srt") => return Format::Srt,
        Some("vtt") => return Format::Vtt,
        _ => {}
    }
    let start = text.trim_start();
    if start.starts_with("WEBVTT") {
        Format::Vtt
    } else if text.lines().take(20).any(is_timing_line) && text.lines().take(5).any(is_cue_number) {
        Format::Srt
    } else {
        Format::Plain
    }
}

/// Cleans `raw` and picks a title: the file name without its extension, or
/// else the first words of the text.
pub fn import(file_name: Option<&str>, raw: &str) -> Result<Imported, ImportError> {
    if raw.len() > MAX_TEXT_BYTES {
        return Err(ImportError::TooLarge);
    }
    let text = match detect_format(file_name, raw) {
        Format::Plain => clean_plain(raw),
        Format::Srt | Format::Vtt => clean_subtitles(raw),
    };
    if text.trim().is_empty() {
        return Err(ImportError::Empty);
    }
    let title = file_name
        .map(|n| n.rsplit_once('.').map_or(n, |(stem, _)| stem))
        .map(|stem| stem.replace(['_', '-'], " ").trim().to_owned())
        .filter(|t| !t.is_empty())
        .unwrap_or_else(|| title_from_text(&text));
    Ok(Imported { title, text })
}

/// Paragraphs separated by blank lines; lines inside a paragraph joined.
pub fn clean_plain(raw: &str) -> String {
    let normalized = raw.replace("\r\n", "\n").replace('\r', "\n");
    let paragraphs: Vec<String> = normalized
        .split("\n\n")
        .map(|block| {
            let mut paragraph = String::new();
            for line in block.lines().map(str::trim).filter(|l| !l.is_empty()) {
                join_line(&mut paragraph, line);
            }
            paragraph
        })
        .filter(|p| !p.is_empty())
        .collect();
    paragraphs.join("\n\n")
}

/// Appends `line` to `acc`. A hyphen at a line end followed by a lowercase
/// letter was a word broken across lines ("consen-\nsus").
fn join_line(paragraph: &mut String, line: &str) {
    if paragraph.ends_with('-') && line.starts_with(char::is_lowercase) {
        paragraph.pop();
    } else if !paragraph.is_empty() {
        paragraph.push(' ');
    }
    paragraph.push_str(line);
}

/// Subtitle cues become running text. A new paragraph starts after a
/// sentence ends once the current one is long enough to read comfortably.
pub fn clean_subtitles(raw: &str) -> String {
    const PARAGRAPH_CHARS: usize = 450;

    let normalized = raw.replace("\r\n", "\n").replace('\r', "\n");
    let mut paragraphs: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut last_line = String::new();
    let mut in_note = false;

    for line in normalized.lines() {
        let line = line.trim();
        if line.is_empty() {
            in_note = false;
            continue;
        }
        // WebVTT header, comments and style blocks.
        if line.starts_with("WEBVTT")
            || line.starts_with("NOTE")
            || line.starts_with("STYLE")
            || line.starts_with("REGION")
        {
            in_note = true;
            continue;
        }
        if in_note || is_cue_number(line) || is_timing_line(line) {
            continue;
        }
        let text = strip_tags(line);
        // Auto-generated captions repeat each line as the next one appears.
        if text.is_empty() || text == last_line {
            continue;
        }
        last_line = text.clone();

        if !current.is_empty() {
            current.push(' ');
        }
        current.push_str(&text);
        if current.len() >= PARAGRAPH_CHARS && current.ends_with(['.', '!', '?', '…']) {
            paragraphs.push(std::mem::take(&mut current));
        }
    }
    if !current.is_empty() {
        paragraphs.push(current);
    }
    paragraphs.join("\n\n")
}

fn is_cue_number(line: &str) -> bool {
    !line.is_empty() && line.chars().all(|c| c.is_ascii_digit())
}

fn is_timing_line(line: &str) -> bool {
    line.contains("-->") && line.chars().next().is_some_and(|c| c.is_ascii_digit())
}

/// Removes `<i>`, `<c.colorE5E5E5>`, `<00:01:02.000>` and `{\an8}` style
/// markup, and decodes the few HTML entities subtitles use.
fn strip_tags(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut depth_angle = false;
    let mut depth_brace = false;
    for c in line.chars() {
        match c {
            '<' => depth_angle = true,
            '>' if depth_angle => depth_angle = false,
            '{' => depth_brace = true,
            '}' if depth_brace => depth_brace = false,
            _ if depth_angle || depth_brace => {}
            _ => out.push(c),
        }
    }
    out.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&nbsp;", " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// The first few words, for documents without a file name.
fn title_from_text(text: &str) -> String {
    const MAX_CHARS: usize = 60;
    let first_line = text.lines().next().unwrap_or_default();
    let mut title = String::new();
    for word in first_line.split_whitespace() {
        if title.chars().count() + word.chars().count() + 1 > MAX_CHARS {
            title.push('…');
            break;
        }
        if !title.is_empty() {
            title.push(' ');
        }
        title.push_str(word);
    }
    title
}

#[cfg(test)]
mod tests {
    use super::*;

    const SRT: &str = "1\r\n00:00:01,000 --> 00:00:03,500\r\nWhen several machines\r\nmust act as one,\r\n\r\n2\r\n00:00:03,600 --> 00:00:06,000\r\n<i>they first need to agree.</i>\r\n";

    const VTT: &str = "WEBVTT\nKind: captions\nLanguage: en\n\nNOTE written by hand\nthis is a comment\n\n00:00:01.000 --> 00:00:03.000 align:start position:0%\nthe leader<00:00:01.500><c> proposes</c>\n\n00:00:03.000 --> 00:00:05.000\nthe leader proposes\nan entry {\\an8}&amp; waits\n";

    #[test]
    fn srt_becomes_running_text() {
        assert_eq!(
            clean_subtitles(SRT),
            "When several machines must act as one, they first need to agree."
        );
        assert_eq!(detect_format(None, SRT), Format::Srt);
    }

    #[test]
    fn vtt_loses_header_notes_tags_and_repeats() {
        assert_eq!(detect_format(None, VTT), Format::Vtt);
        assert_eq!(clean_subtitles(VTT), "the leader proposes an entry & waits");
    }

    #[test]
    fn long_subtitles_are_split_into_paragraphs_at_sentence_ends() {
        let cue = "This sentence is part of a long lecture transcript.";
        let raw: String = (1..=30)
            .map(|i| format!("{i}\n00:00:{i:02},000 --> 00:00:{i:02},900\n{cue} {i}.\n\n"))
            .collect();
        let text = clean_subtitles(&raw);
        let paragraphs: Vec<_> = text.split("\n\n").collect();
        assert!(paragraphs.len() >= 3, "{} paragraphs", paragraphs.len());
        assert!(paragraphs.iter().all(|p| p.ends_with('.')));
    }

    #[test]
    fn plain_text_keeps_paragraphs_and_joins_broken_lines() {
        let raw = "A cluster reaches con-\nsensus when a majority\naccepts a value.\n\n\n\nNext   paragraph.\r\n";
        assert_eq!(
            clean_plain(raw),
            "A cluster reaches consensus when a majority accepts a value.\n\nNext   paragraph."
        );
    }

    #[test]
    fn hyphen_before_a_capital_is_kept() {
        assert_eq!(clean_plain("Rust-\nBased tools"), "Rust- Based tools");
    }

    #[test]
    fn title_comes_from_file_name_or_first_words() {
        let from_file = import(Some("lecture_04-consensus.srt"), SRT).unwrap();
        assert_eq!(from_file.title, "lecture 04 consensus");

        let pasted = import(None, "Agreeing on one value\n\nWhen several machines...").unwrap();
        assert_eq!(pasted.title, "Agreeing on one value");

        let long = "word ".repeat(40);
        let t = import(None, &long).unwrap().title;
        assert!(t.ends_with('…') && t.chars().count() <= 61, "{t}");
    }

    #[test]
    fn rejects_empty_huge_and_non_utf8_input() {
        assert_eq!(import(None, "  \n\n "), Err(ImportError::Empty));
        assert_eq!(
            import(Some("x.srt"), "1\n00:00:01,000 --> 00:00:02,000\n\n"),
            Err(ImportError::Empty)
        );
        assert_eq!(
            import(None, &"a".repeat(MAX_TEXT_BYTES + 1)),
            Err(ImportError::TooLarge)
        );
        // "ş" in Windows-1254 is the single byte 0xFE: not valid UTF-8.
        assert_eq!(decode(b"Ba\xFEka"), Err(ImportError::NotUtf8));
        assert_eq!(decode("\u{FEFF}çok".as_bytes()), Ok("çok"));
    }

    #[test]
    fn extension_wins_over_content() {
        assert_eq!(detect_format(Some("notes.TXT"), SRT), Format::Srt);
        assert_eq!(detect_format(Some("talk.vtt"), "no header"), Format::Vtt);
        assert_eq!(
            detect_format(Some("story.txt"), "Just prose."),
            Format::Plain
        );
    }
}
