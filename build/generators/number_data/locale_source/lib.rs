//! Shared pinned LDML families and expressions for localized patterns.
#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fmt::Write;
use std::fs;
use std::path::Path;

use jillclimb_cldr_xml::without_comments;

/// The first key of each chain names a pattern table. Append root as
/// the final parent. The second field selects a cardinal rule set.
/// CLDR places `en_IN` under `en_001`. Both `sr_Latn` and `zh_Hant`
/// inherit directly from root.
/// `en_US` and `zh_Hant_TW` contribute no overrides to these families.
pub const SOURCES: &[(&[&str], &str)] = &[
    (&["ar"], "ar"),
    (&["ar_SA", "ar"], "ar"),
    (&["ar_SS", "ar"], "ar"),
    (&["de"], "de"),
    (&["en"], "en"),
    (&["en_IN", "en_001", "en"], "en"),
    (&["es"], "es"),
    (&["hi"], "hi"),
    (&["ja"], "ja"),
    (&["ko"], "ko"),
    (&["pl"], "pl"),
    (&["pt"], "pt"),
    (&["pt_PT", "pt"], "pt-PT"),
    (&["sr"], "sr"),
    (&["sr_Latn"], "sr"),
    (&["tr"], "tr"),
    (&["zh"], "zh"),
    (&["zh_Hant"], "zh"),
];

const VARIANTS: [(&str, &str); 5] = [
    ("zero", "Zero"),
    ("one", "One"),
    ("two", "Two"),
    ("few", "Few"),
    ("many", "Many"),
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

pub fn is_category(count: &str) -> bool {
    count == "other" || VARIANTS.iter().any(|(key, _)| *key == count)
}

/// Emit the default and only the cardinal variants that differ from it.
pub fn forms<T>(
    other: &str,
    mut variant: impl FnMut(&'static str) -> Option<T>,
    mut render: impl FnMut(&str) -> String,
) -> String
where
    T: AsRef<str>,
{
    let mut result = format!("Forms {{ other: {}, more: &[", render(other));
    for (count, category) in VARIANTS {
        if let Some(value) = variant(count)
            && value.as_ref() != other
        {
            write!(
                result,
                "(Category::{category}, {}),",
                render(value.as_ref())
            )
            .unwrap();
        }
    }
    result.push_str("] }");
    result
}

/// Split a pattern around its one numeric placeholder.
///
/// # Panics
/// Aborts generation for a missing or additional placeholder.
pub fn label(text: &str) -> String {
    let (before, after) = text.split_once("{0}").unwrap();
    assert!(!before.contains(['{', '}']) && !after.contains(['{', '}']));
    format!("Label {{ before: {before:?}, after: {after:?} }}")
}
