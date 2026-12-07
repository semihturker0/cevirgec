//! Term packs built into the app (see packs/README.md).
//!
//! Installed on first start, and again when a pack's version changes in a
//! new release. The version installed last is remembered in the settings,
//! so a pack the user removed stays removed until its next version.

use cevirgec_core::card::Timestamp;
use cevirgec_core::pack::TermPack;
use cevirgec_core::store::Store;

/// English → Turkish from Wiktionary, CC BY-SA 4.0 (packs/ATTRIBUTION.md).
const PACKS: &[&[u8]] = &[include_bytes!("../../../packs/wiktionary-en-tr.json.gz")];

/// Installs each built-in pack this database has not seen in this version.
/// Problems are logged, never fatal: the app works without packs.
pub fn install_builtin_packs(store: &mut Store, now: Timestamp) {
    for bytes in PACKS {
        // A built-in pack that does not parse is a build mistake; the tests
        // below catch it before a release.
        let pack = match TermPack::from_bytes(bytes) {
            Ok(pack) => pack,
            Err(e) => {
                report!("built-in term pack is broken: {e}");
                continue;
            }
        };
        let key = format!("packs.builtin.{}", pack.id);
        if store.setting(&key).ok().flatten().as_deref() == Some(pack.version.as_str()) {
            continue;
        }
        match store.install_pack(&pack, now) {
            Ok(info) => {
                report!("installed built-in term pack {} {}", info.id, info.version);
                if let Err(e) = store.set_setting(&key, &pack.version) {
                    report!("could not remember the built-in pack version: {e}");
                }
            }
            Err(e) => report!("could not install built-in term pack {}: {e}", pack.id),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_packs_parse_and_name_their_license() {
        for bytes in PACKS {
            let pack = TermPack::from_bytes(bytes).expect("built-in pack parses");
            assert_eq!(pack.license, "CC-BY-SA-4.0");
            assert!(pack.attribution.contains("Wiktionary contributors"));
        }
    }

    #[test]
    fn installed_once_per_version_and_removal_is_kept() {
        let mut store = Store::open_in_memory().unwrap();
        install_builtin_packs(&mut store, 1);
        let installed = store.list_packs().unwrap();
        assert_eq!(installed.len(), PACKS.len());
        assert!(
            !store
                .lookup_term("water", "en", "tr", "general")
                .unwrap()
                .is_empty()
        );

        // The user removes it; the next start must not bring it back.
        store.delete_pack(&installed[0].id).unwrap();
        install_builtin_packs(&mut store, 2);
        assert!(store.list_packs().unwrap().is_empty());
    }
}
