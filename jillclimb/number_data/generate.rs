//! Extract locale, currency and sanctioned unit fields from pinned LDML.
#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::fs;
use std::path::Path;

use cldr_xml::{Element, select, without_comments};
use number_unit::{Currency, Unit, available_units};

// Each list ends with root. Supplemental parentLocales places en_IN
// under en_001 and zh_Hant directly under root. zh_Hant_TW adds no data.
const SOURCES: &[(&[&str], &str)] = &[
    (&["de"], "de"),
    (&["en"], "en"),
    (&["en_IN", "en_001", "en"], "en"),
    (&["ja"], "ja"),
    (&["ko"], "ko"),
    (&["pt"], "pt"),
    (&["pt_PT", "pt"], "pt-PT"),
    (&["zh"], "zh"),
    (&["zh_Hant"], "zh"),
];

#[derive(Default)]
struct Measures<'a> {
    units: BTreeMap<&'a str, BTreeMap<&'a str, Vec<Element<'a>>>>,
    per: BTreeMap<&'a str, String>,
}

impl<'a> Measures<'a> {
    fn read(&mut self, source: &'a str) {
        for group in select(source, "unitLength") {
            let width = group.attr("type").unwrap();
            for unit in select(group.body(), "unit") {
                let Some((_, name)) = unit.attr("type").unwrap().split_once('-') else {
                    continue;
                };
                if Unit::parse(&name.encode_utf16().collect::<Vec<_>>()).is_some() {
                    self.units
                        .entry(name)
                        .or_default()
                        .entry(width)
                        .or_default()
                        .push(unit);
                }
            }
            if let Some(compound) =
                select(group.body(), "compoundUnit").find(|entry| entry.attr("type") == Some("per"))
                && let Some(pattern) = compound.field("compoundUnitPattern", "alt", None)
            {
                assert!(pattern.contains("{0}") && pattern.contains("{1}"));
                self.per.entry(width).or_insert(pattern);
            }
        }
    }

    fn emit(&self) -> usize {
        for key in available_units() {
            assert!(self.units.contains_key(key));
        }
        let mut longest = 0;
        println!("units: &[");
        for (name, patterns) in &self.units {
            println!("Unit {{ name: {name:?},");
            for width in ["short", "narrow", "long"] {
                // Root aliases missing narrow and long patterns to short.
                let field = |key: &str, count| {
                    for size in [width, "short"] {
                        if let Some(entries) = patterns.get(size) {
                            for entry in entries {
                                let found = select(entry.body(), key).find(|p| {
                                    p.attr("count") == count
                                        && p.attr("case").is_none()
                                        && p.attr("alt").is_none()
                                });
                                if let Some(found) = found {
                                    return Some(found.text());
                                }
                            }
                        }
                    }
                    None
                };
                let other = field("unitPattern", Some("other"))
                    .unwrap_or_else(|| panic!("missing {width} {name}"));
                let one = field("unitPattern", Some("one")).unwrap_or_else(|| other.clone());
                let per = field("perUnitPattern", None).unwrap_or_else(|| {
                    let denominator = one.replace("{0}", "");
                    let pattern = self.per.get(width).unwrap_or(&self.per["short"]);
                    pattern.replace("{1}", denominator.trim())
                });
                println!("{width}: Patterns {{");
                for (key, pattern) in [("one", one), ("other", other), ("per", per)] {
                    let (before, after) = pattern.split_once("{0}").unwrap();
                    assert!(!before.is_empty() || !after.is_empty());
                    assert!(!before.contains(['{', '}']) && !after.contains(['{', '}']));
                    longest = longest.max(before.len() + after.len());
                    println!("{key}: Label {{ before: {before:?}, after: {after:?} }},");
                }
                println!("}},");
            }
            println!("}},");
        }
        println!("],");
        2 * longest
    }
}

fn main() {
    let mut args = env::args_os().skip(1);
    let supplemental = without_comments(&fs::read_to_string(args.next().unwrap()).unwrap());
    let mut files = BTreeMap::new();
    for path in args {
        let stem = Path::new(&path).file_stem().unwrap().to_str().unwrap();
        let data = without_comments(&fs::read_to_string(&path).unwrap());
        assert!(files.insert(stem.to_owned(), data).is_none());
    }
    println!("Tables {{");
    let digits = currency_data(&files["en"], &supplemental);
    let mut width = 0;
    for &(parents, plural) in SOURCES {
        let field = parents[0].to_ascii_lowercase();
        println!(
            "{field}: Table {{ plural: &{:?},",
            plural.encode_utf16().collect::<Vec<_>>()
        );
        let mut numbers = Vec::new();
        let mut measures = Measures::default();
        for key in parents.iter().copied().chain(["root"]) {
            let source = &files[key];
            if let Some(section) = select(source, "numbers").next() {
                numbers.push(section.body());
            }
            measures.read(source);
        }
        layout_source::emit(&numbers, plural);
        currencies(&numbers, &digits);
        width = width.max(measures.emit());
        println!("}},");
    }
    println!("width: {width} }}");
}

fn currency_data<'a>(english: &'a str, supplemental: &'a str) -> BTreeMap<&'a str, u8> {
    let data = select(supplemental, "currencyData").next().unwrap().body();
    let mut digits = BTreeMap::new();
    for entry in select(data, "info") {
        let count = entry.attr("digits").unwrap().parse::<u8>().unwrap();
        assert!(count <= 100);
        assert!(
            digits
                .insert(entry.attr("iso4217").unwrap(), count)
                .is_none()
        );
    }
    assert_eq!(digits.remove("DEFAULT"), Some(2));
    let mut active = BTreeSet::new();
    for entry in select(data, "currency") {
        if entry.attr("to").is_none() && entry.attr("tender") != Some("false") {
            active.insert(entry.attr("iso4217").unwrap());
        }
    }
    let section = select(english, "currencies").next().unwrap();
    for entry in select(section.body(), "currency") {
        digits.entry(entry.attr("type").unwrap()).or_insert(2);
    }
    println!("active: &[");
    for code in active {
        assert!(digits.contains_key(code));
        println!("{code:?},");
    }
    println!("],");
    digits
}

fn currencies(sources: &[&str], digits: &BTreeMap<&str, u8>) {
    let mut fields = BTreeMap::<_, Vec<_>>::new();
    for source in sources {
        if let Some(section) = select(source, "currencies").next() {
            for entry in select(section.body(), "currency") {
                fields
                    .entry(entry.attr("type").unwrap())
                    .or_default()
                    .push(entry);
            }
        }
    }
    for &key in digits.keys() {
        fields.entry(key).or_default();
    }
    println!("currencies: &[");
    for (code, entries) in fields {
        let currency = Currency::parse(&code.encode_utf16().collect::<Vec<_>>()).unwrap();
        assert_eq!(Some(code), currency.code());
        let symbol = |alt| entries.iter().find_map(|e| e.field("symbol", "alt", alt));
        let narrow = symbol(Some("narrow"));
        let symbol = symbol(None);
        let symbol = symbol.as_deref().unwrap_or(code);
        let narrow = narrow.as_deref().unwrap_or(symbol);
        let name = |count| {
            entries
                .iter()
                .find_map(|e| e.field("displayName", "count", count))
        };
        let display = name(None);
        let display = display.as_deref().unwrap_or(code);
        let other = name(Some("other"));
        let other = other.as_deref().unwrap_or(display);
        let one = name(Some("one"));
        let one = one.as_deref().unwrap_or(other);
        let count = digits.get(code).copied().unwrap_or(2);
        println!(
            "Currency {{ code: {code:?}, digits: {count}, symbol: {symbol:?}, narrow: {narrow:?}, one: {one:?}, other: {other:?}, display: {display:?} }},"
        );
    }
    println!("],");
}
