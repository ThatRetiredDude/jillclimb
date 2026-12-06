//! Extract the currency and sanctioned unit fields from pinned English LDML.
#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::fs;

use number_unit::{Currency, Unit, available_units};

#[derive(Clone, Copy)]
struct Element<'a> {
    attributes: &'a str,
    body: &'a str,
}

impl<'a> Element<'a> {
    fn attr(self, key: &str) -> Option<&'a str> {
        let prefix = format!(" {key}=\"");
        let (_, value) = self.attributes.split_once(&prefix)?;
        Some(value.split_once('"').unwrap().0)
    }

    fn field(self, name: &str, key: &str, value: Option<&str>) -> Option<String> {
        let mut matches = elements(self.body, name).filter(|entry| entry.attr(key) == value);
        let text = matches.next()?.body;
        assert!(matches.next().is_none());
        assert!(!text.is_empty() && !text.contains('<'));
        assert!(!text.replace("&amp;", "").contains('&'));
        Some(text.replace("&amp;", "&"))
    }
}

fn main() {
    let mut args = env::args_os().skip(1);
    let mut read = || {
        let data = fs::read_to_string(args.next().unwrap()).unwrap();
        let mut result = String::new();
        let mut rest = data.as_str();
        while let Some((before, comment)) = rest.split_once("<!--") {
            result.push_str(before);
            rest = comment.split_once("-->").unwrap().1;
        }
        result.push_str(rest);
        result
    };
    let english = read();
    let root = read();
    let supplemental = read();
    assert!(args.next().is_none());
    println!("Tables {{");
    currencies(&english, &root, &supplemental);
    units(&english);
    println!("}}");
}

fn currencies(english: &str, root: &str, supplemental: &str) {
    let data = elements(supplemental, "currencyData").next().unwrap().body;
    let mut digits = BTreeMap::new();
    for entry in elements(data, "info") {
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
    for entry in elements(data, "currency") {
        if entry.attr("to").is_none() && entry.attr("tender") != Some("false") {
            active.insert(entry.attr("iso4217").unwrap());
        }
    }
    let english = currency_map(english);
    let root = currency_map(root);
    println!("active: &[");
    for code in active {
        assert!(english.contains_key(code));
        println!("{code:?},");
    }
    println!("], currencies: &[");
    for (code, entry) in english {
        let symbol = |alt| {
            entry
                .field("symbol", "alt", alt)
                .or_else(|| root.get(code)?.field("symbol", "alt", alt))
        };
        let narrow = symbol(Some("narrow"));
        let symbol = symbol(None);
        let symbol = symbol.as_deref().unwrap_or(code);
        let narrow = narrow.as_deref().unwrap_or(symbol);
        let display = entry.field("displayName", "count", None).unwrap();
        let one = entry.field("displayName", "count", Some("one")).unwrap();
        let other = entry.field("displayName", "count", Some("other")).unwrap();
        let count = digits.remove(code).unwrap_or(2);
        println!(
            "Currency {{ code: {code:?}, digits: {count}, symbol: {symbol:?}, narrow: {narrow:?}, one: {one:?}, other: {other:?}, display: {display:?} }},"
        );
    }
    // Any other currency takes the same two-place fallback as an unknown code.
    assert!(digits.values().all(|&d| d == 2));
    println!("],");
}

fn currency_map(input: &str) -> BTreeMap<&str, Element<'_>> {
    let section = elements(input, "currencies").next().unwrap();
    let mut map = BTreeMap::new();
    for entry in elements(section.body, "currency") {
        let code = entry.attr("type").unwrap();
        let currency = Currency::parse(&code.encode_utf16().collect::<Vec<_>>()).unwrap();
        assert_eq!(Some(code), currency.code());
        assert!(map.insert(code, entry).is_none());
    }
    map
}

fn units(english: &str) {
    let mut measures = BTreeMap::<_, BTreeMap<_, _>>::new();
    for group in elements(english, "unitLength") {
        let width = group.attr("type").unwrap();
        for unit in elements(group.body, "unit") {
            let Some((_, name)) = unit.attr("type").unwrap().split_once('-') else {
                continue;
            };
            if Unit::parse(&name.encode_utf16().collect::<Vec<_>>()).is_none() {
                continue;
            }
            let all = measures.entry(name).or_default();
            assert!(all.insert(width, unit).is_none());
        }
    }
    for key in available_units() {
        assert!(measures.contains_key(key));
    }
    let mut longest = 0;
    println!("units: &[");
    for (name, patterns) in measures {
        println!("Unit {{ name: {name:?},");
        for width in ["short", "narrow", "long"] {
            let entry = patterns.get(width).unwrap();
            let mut suffix = |field: &str, count| {
                let value = entry.field(field, "count", count)?;
                let text = value.strip_prefix("{0}").unwrap();
                assert!(!text.is_empty() && !text.contains(['{', '}']));
                longest = longest.max(text.len());
                Some(text.to_owned())
            };
            let one = suffix("unitPattern", Some("one")).unwrap();
            let other = suffix("unitPattern", Some("other")).unwrap();
            let per = suffix("perUnitPattern", None);
            println!("{width}: Patterns {{ one: {one:?}, other: {other:?}, per: {per:?} }},");
        }
        println!("}},");
    }
    let width = 2 * longest + " per ".len();
    println!("], width: {width},");
}

// None of the selected elements nest within another element of the same
// name in this release. All selected attribute values are double quoted.
fn elements<'a>(mut xml: &'a str, name: &str) -> impl Iterator<Item = Element<'a>> + use<'a> {
    let prefix = format!("<{name}");
    let end = format!("</{name}>");
    std::iter::from_fn(move || {
        loop {
            let (_, rest) = xml.split_once(&prefix)?;
            xml = rest;
            if !rest.starts_with([' ', '>', '/']) {
                continue;
            }
            let (attributes, rest) = rest.split_once('>').unwrap();
            let (body, tail) = if attributes.ends_with('/') {
                ("", rest)
            } else {
                rest.split_once(&end).unwrap()
            };
            xml = tail;
            return Some(Element { attributes, body });
        }
    })
}
