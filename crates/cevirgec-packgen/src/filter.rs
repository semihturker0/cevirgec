//! What is left out of a pack.
//!
//! Only personal names: Wiktionary lists tens of thousands of surnames and
//! given names, which a reader never needs explained and which would bury
//! real words. Everything else stays, rude words included: a reader who
//! meets one in a text needs its meaning most of all. Such senses keep
//! their labels ("vulgar", "offensive"), and the app shows them.

use crate::wiktionary::{WSense, category_names};

/// Parts of speech that are names, not words.
const NAME_POS: &[&str] = &["name", "proper noun"];

/// Lowercase pieces of category names for personal names, in the editions
/// used (English and Turkish).
const NAME_CATEGORIES: &[&str] = &[
    "soyad",
    "kız adları",
    "erkek adları",
    "given names",
    "surnames",
];

pub fn is_name_pos(pos: &str) -> bool {
    NAME_POS.contains(&pos)
}

/// True for a sense that only says "a surname" or "a given name".
pub fn is_name_sense(sense: &WSense) -> bool {
    category_names(&sense.categories).any(|c| {
        let c = c.to_lowercase();
        NAME_CATEGORIES.iter().any(|n| c.contains(n))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn sense(categories: &[&str]) -> WSense {
        WSense {
            glosses: vec!["x".into()],
            categories: categories.iter().map(|c| json!(c)).collect(),
            ..Default::default()
        }
    }

    #[test]
    fn names_are_recognised() {
        assert!(is_name_sense(&sense(&["İngilizce soyadlar"])));
        assert!(is_name_sense(&sense(&["English given names"])));
        assert!(!is_name_sense(&sense(&["İngilizce argo"])));
        assert!(is_name_pos("name"));
        assert!(!is_name_pos("noun"));
    }

    #[test]
    fn object_shaped_categories_are_read_too() {
        let mut s = sense(&[]);
        s.categories = vec![json!({"name": "English surnames", "kind": "other"})];
        assert!(is_name_sense(&s));
    }
}
