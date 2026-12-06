//! Shared pinned LDML families for number and relative time patterns.
#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::path::Path;

use cldr_xml::without_comments;

/// The first key of each chain names a pattern table. Append root as
/// the final parent. The second field selects a cardinal rule set.
/// CLDR places `en_IN` under `en_001` and `zh_Hant` directly under root.
/// `en_US` and `zh_Hant_TW` contribute no overrides to these families.
pub const SOURCES: &[(&[&str], &str)] = &[
    (&["de"], "de"),
    (&["en"], "en"),
    (&["en_IN", "en_001", "en"], "en"),
    (&["es"], "es"),
    (&["ja"], "ja"),
    (&["ko"], "ko"),
    (&["pt"], "pt"),
    (&["pt_PT", "pt"], "pt-PT"),
    (&["zh"], "zh"),
    (&["zh_Hant"], "zh"),
];

/// Index the pinned XML files by their locale identifiers.
///
/// # Panics
/// A missing, unreadable or duplicate file aborts generation.
pub fn load(paths: impl Iterator<Item = OsString>) -> BTreeMap<String, String> {
    let mut files = BTreeMap::new();
    for path in paths {
        let stem = Path::new(&path).file_stem().unwrap().to_str().unwrap();
        let data = without_comments(&fs::read_to_string(&path).unwrap());
        assert!(files.insert(stem.to_owned(), data).is_none());
    }
    files
}
