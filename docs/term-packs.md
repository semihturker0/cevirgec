# Term packs

A term pack answers word lookups without asking an AI provider: zero
tokens, works offline. cevirgec reads packs in the format below; the
reference implementation is `crates/cevirgec-core/src/pack.rs`.

## Format (version 1)

One JSON file per language pair, UTF-8, optionally gzip-compressed
(`.json.gz`). Empty optional fields may be left out.

```json
{
  "format": 1,
  "id": "wiktionary-en-tr",
  "name": "Wiktionary en → tr",
  "version": "2026.10.01",
  "source": "en",
  "target": "tr",
  "domain": "",
  "license": "CC-BY-SA-4.0",
  "attribution": "Content from Wiktionary, by Wiktionary contributors, under CC BY-SA 4.0 ...",
  "url": "https://kaikki.org/dictionary/rawdata.html",
  "entries": [
    {
      "term": "free",
      "pos": "adj",
      "pronunciation": "/fɹiː/",
      "forms": ["freer", "freest"],
      "equivalents": ["özgür", "serbest"],
      "senses": [
        {
          "meaning": "",
          "gloss": "azat, hür, özgür",
          "hint": "",
          "topics": [],
          "tags": [],
          "example": "",
          "example_translation": ""
        }
      ]
    }
  ]
}
```

| Field | Meaning |
|---|---|
| `format` | Always `1` for this version. Readers refuse packs with a higher number. |
| `id` | Stable identifier. Installing a pack with the same id replaces the old one. |
| `version` | Any text that sorts by age; dates are easiest. |
| `source`, `target` | Language codes: the terms' language, and the language of meanings. |
| `domain` | `software`, `medicine`, `law`, or empty for a pack that serves every text. |
| `license` | SPDX identifier of the content's license. Required. |
| `attribution` | Who made the content and where it comes from. Required; shown with every answer. |
| `term` | Dictionary form. May be several words ("load balancer"). |
| `forms` | Other spellings that should find the entry: inflections, plurals, variants. |
| `equivalents` | Short equivalents in the target language, most common first. |
| `senses[].meaning` | A few words in the target language. |
| `senses[].gloss` | A definition in the target language. |
| `senses[].hint` | A short label in the source language when there is no gloss. |
| `senses[].topics` | Subject areas in English (`informatics`, `medicine`, `law`...). Senses matching the text's field come first. |
| `senses[].tags` | Usage labels in English (`informal`, `archaic`, `vulgar`...). Rude senses are never shown first. |

An entry must say something: at least one equivalent, or a sense with a
meaning or a gloss.

### How the app orders answers

The field of a text picks the topics that count as its own (the full
list is `domain_topics` in `pack.rs`): software takes `informatics`,
`computing`, `programming`...; medicine takes `medicine`, `anatomy`,
`pharmacology`...; law takes `law` and `legal`. Within an entry, senses
with one of those topics come first and rude senses last; otherwise the
pack's order is kept, so put the most common sense first. Across entries,
an entry found by its term comes before one found through `forms`, a pack
made for the text's field before a general one, then the entry with more
senses (usually the more common word: "run" the verb before the
adjective), and an entry with nothing but rude senses last.

## Rules for packs shipped with cevirgec

- **License.** Content must be under an open license that allows sharing
  and changes (CC0, CC BY, CC BY-SA). Packs built from Wiktionary are
  CC BY-SA 4.0, because Wiktionary is; anything derived from them stays
  under the same license.
- **Attribution.** `attribution` names the source, its authors (for wikis,
  "Wiktionary contributors"), the license, and what was changed.
- **Every word answers.** A reader who meets a rude word in a text needs
  its meaning as much as any other, so such words stay. Their senses keep
  labels like `vulgar` or `offensive` in `tags`, and the app shows them as
  a warning; equivalents of rude senses are listed last. Personal names
  (surnames, given names) are left out: tens of thousands of them would
  bury real words.

## Packs built into the app

`packs/` holds the packs that ship inside cevirgec (only English → Turkish
for now; see `packs/README.md`). The app installs them on first start and
again when a pack's `version` changes, and remembers the version it
installed: a pack the user removed stays removed until its next version.

## Packs made from cards

**Cards → Share as a term pack** writes the cards of one language pair as a
pack: each word with its meanings, and the word as it appeared in the text
as a form. The sentences cards were saved with are left out: they come from
texts other people wrote. Such packs are always CC BY-SA 4.0, with the
maker's name in `attribution`: the app does not record which meanings came
from a Wiktionary pack, so share-alike is the license that is always
allowed. Their id is `cards-<name>-<source>-<target>`, so exporting again
under the same name replaces the pack for whoever installs the new file.

## Building the Wiktionary packs

`cevirgec-packgen` builds a pack from [Wiktextract](https://github.com/tatuylonen/wiktextract)
data published at <https://kaikki.org/dictionary/rawdata.html>. The same
input always gives the same pack.

```bash
# Turkish Wiktionary (definitions in Turkish), about 46 MB:
curl -sSO https://kaikki.org/dictionary/downloads/tr/tr-extract.jsonl.gz

# English Wiktionary (pronunciations, forms, translation tables), about 3 GB,
# streamed instead of stored:
curl -sS https://kaikki.org/dictionary/raw-wiktextract-data.jsonl.gz |
  cargo run --release -p cevirgec-packgen -- \
    --source en --target tr \
    --target-edition tr-extract.jsonl.gz \
    --english-edition - \
    --version 2026.10.01 \
    --out wiktionary-en-tr.json.gz
```

`--version` should be the date of the Wiktionary dump the data was
extracted from (shown on the kaikki.org download page).
