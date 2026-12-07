# Built-in term packs

| File | Pair | Entries | License |
|---|---|---|---|
| `wiktionary-en-tr.json.gz` | English → Turkish | 69,829 | CC BY-SA 4.0 |

These files are built into the app (`include_bytes!` in
`crates/cevirgec-app/src/builtin.rs`) and installed on first start, and
again whenever a new version of a pack ships. A user who removes a
built-in pack keeps it removed until its next version.

**License.** The packs are not under the app's AGPL: their content comes
from Wiktionary and stays under CC BY-SA 4.0. See
[ATTRIBUTION.md](ATTRIBUTION.md), which also goes into every release zip.
Changes to a pack are shared under the same license.

**Rebuilding.** The format is described in
[docs/term-packs.md](../docs/term-packs.md), together with the
`cevirgec-packgen` command that builds a pack from Wiktextract data. The
same input always gives the same file. After rebuilding, update the version
(the dump date, `--version`) so that installed apps pick up the new pack.

**Content notes.** Rude words stay in the pack with their usage labels; the
app marks them and never shows a rude sense first. Wiktionary does not
label every rude sense, so a few appear unmarked. Personal names are left
out.
