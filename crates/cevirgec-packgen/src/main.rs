//! Builds a term pack from Wiktextract data.
//!
//! cevirgec-packgen --source en --target tr \
//!     --target-edition tr-extract.jsonl.gz \
//!     --english-edition raw-wiktextract-data.jsonl.gz \
//!     --version 2026.10.01 --out wiktionary-en-tr.json.gz
//!
//! Inputs may be gzip-compressed or not; "-" reads standard input, so the
//! large English file can be streamed without storing it:
//!
//! curl -sS https://kaikki.org/dictionary/raw-wiktextract-data.jsonl.gz |
//!     cevirgec-packgen ... --english-edition - ...
//!
//! Data: https://kaikki.org/dictionary/rawdata.html (Wiktionary content,
//! CC BY-SA 4.0). See docs/term-packs.md.

use std::error::Error;
use std::fs::File;
use std::io::{BufRead, BufReader, Read};

use cevirgec_core::pack::{FORMAT, TermPack};
use cevirgec_packgen::build::Builder;
use cevirgec_packgen::wiktionary::parse_line;

fn arg(args: &[String], name: &str) -> Option<String> {
    let at = args.iter().position(|a| a == name)?;
    args.get(at + 1).cloned()
}

fn required(args: &[String], name: &str) -> Result<String, Box<dyn Error>> {
    arg(args, name).ok_or_else(|| format!("missing {name} (see the top of main.rs)").into())
}

/// Lines of a file or of standard input ("-"), gunzipped if needed.
fn lines(path: &str) -> Result<Box<dyn BufRead>, Box<dyn Error>> {
    let raw: Box<dyn Read> = if path == "-" {
        Box::new(std::io::stdin().lock())
    } else {
        Box::new(File::open(path).map_err(|e| format!("{path}: {e}"))?)
    };
    let mut reader = BufReader::with_capacity(1 << 20, raw);
    let gzip = reader.fill_buf()?.starts_with(&[0x1f, 0x8b]);
    Ok(if gzip {
        Box::new(BufReader::with_capacity(
            1 << 20,
            flate2::bufread::MultiGzDecoder::new(reader),
        ))
    } else {
        Box::new(reader)
    })
}

/// Feeds every line to `add`; prints progress to stderr.
fn read(path: &str, mut add: impl FnMut(&str)) -> Result<(), Box<dyn Error>> {
    let mut seen = 0u64;
    let mut buf = String::new();
    let mut input = lines(path)?;
    loop {
        buf.clear();
        if input.read_line(&mut buf)? == 0 {
            break;
        }
        seen += 1;
        if seen.is_multiple_of(1_000_000) {
            eprintln!("{path}: {} M lines", seen / 1_000_000);
        }
        add(&buf); // parse_line skips other languages cheaply
    }
    eprintln!("{path}: {seen} lines");
    Ok(())
}

fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<String> = std::env::args().collect();
    let source = required(&args, "--source")?;
    let target = required(&args, "--target")?;
    let target_edition = required(&args, "--target-edition")?;
    let english_edition = arg(&args, "--english-edition");
    let version = required(&args, "--version")?;
    let out = required(&args, "--out")?;

    let mut builder = Builder::new(&target);
    read(&target_edition, |line| {
        if let Some(entry) = parse_line(line, &source) {
            builder.add_target_edition(entry);
        }
    })?;
    if let Some(path) = &english_edition {
        read(path, |line| {
            if let Some(entry) = parse_line(line, &source) {
                builder.add_english_edition(entry);
            }
        })?;
    }

    let editions = if english_edition.is_some() {
        format!("{target}.wiktionary.org and en.wiktionary.org")
    } else {
        format!("{target}.wiktionary.org")
    };
    let (pack, stats) = builder.finish(TermPack {
        format: FORMAT,
        id: format!("wiktionary-{source}-{target}"),
        name: format!("Wiktionary {source} → {target}"),
        version: version.clone(),
        source,
        target,
        domain: String::new(),
        license: "CC-BY-SA-4.0".into(),
        attribution: format!(
            "Content from Wiktionary ({editions}), by Wiktionary contributors, \
             under CC BY-SA 4.0, extracted with Wiktextract (kaikki.org), dump of {version}. \
             Personal names left out; converted by cevirgec-packgen. This pack is shared under the same license."
        ),
        url: "https://kaikki.org/dictionary/rawdata.html".into(),
        entries: Vec::new(),
    });
    pack.check()?;

    let senses: usize = pack.entries.iter().map(|e| e.senses.len()).sum();
    let bytes = pack.to_gzip();
    std::fs::write(&out, &bytes)?;
    eprintln!(
        "{out}: {} entries, {senses} senses, {:.1} MB; left out {} name senses; used {} translations",
        pack.entries.len(),
        bytes.len() as f64 / 1e6,
        stats.senses_names,
        stats.translations_used,
    );
    Ok(())
}
