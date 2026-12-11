//! Extract locale, currency and sanctioned unit fields from pinned LDML.
#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::fs;

use jillclimb_cldr_xml::{Element, select, without_comments};
use jillclimb_locale_source::SOURCES;
use jillclimb_number_locale::Locale;
use jillclimb_number_unit::{Currency, Unit, available_units};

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
                let per = field("perUnitPattern", None).unwrap_or_else(|| {
                    let one = field("unitPattern", Some("one")).unwrap_or_else(|| other.clone());
                    let denominator = one.replace("{0}", "");
                    let pattern = self.per.get(width).unwrap_or(&self.per["short"]);
                    pattern.replace("{1}", denominator.trim())
                });
                let mut measure = |text: &str| {
                    let label = jillclimb_locale_source::label(text);
                    let length = text.len() - "{0}".len();
                    assert!(length > 0);
                    longest = longest.max(length);
                    label
                };
                let per = measure(&per);
                let forms = jillclimb_locale_source::forms(
                    &other,
                    |count| {
                        let mut text = field("unitPattern", Some(count))?;
                        // ECMA-402 NumberFormat Patterns require the number.
                        // Retain the inflected unit in the locale's usual
                        // position when CLDR would omit a one or two.
                        if !text.contains("{0}") {
                            assert!(!text.is_empty() && other.starts_with("{0} "));
                            text.insert_str(0, "{0} ");
                        }
                        Some(text)
                    },
                    measure,
                );
                println!("{width}: Patterns {{ forms: {forms}, per: {per} }},");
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
    let files = jillclimb_locale_source::load(args);
    println!("Tables {{");
    let digits = currency_data(&files["en"], &supplemental);
    println!("families: Families {{");
    let mut width = 0;
    let mut canonical = Vec::new();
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
        let name = parents[0].replace('_', "-");
        let locale = Locale::lookup(&name.encode_utf16().collect::<Vec<_>>()).unwrap();
        let default = numbers
            .iter()
            .flat_map(|n| select(n, "defaultNumberingSystem"))
            .find(|s| s.attr("alt").is_none())
            .unwrap();
        let default = default.text();
        assert_eq!(default, locale.system(None).name());
        let mut systems = vec![default];
        for key in ["native", "traditional", "finance"] {
            let preferred = numbers
                .iter()
                .flat_map(|n| select(n, "otherNumberingSystems"))
                .find_map(|group| group.field(key, "alt", None));
            // LDML also lists algorithmic systems outside ECMA-402's
            // decimal inventory. Only advertise systems we can render.
            if let Some(name) = preferred
                && !systems.contains(&name)
                && jillclimb_numbering_system::System::parse(
                    &name.encode_utf16().collect::<Vec<_>>(),
                )
                .is_some()
            {
                systems.push(name);
            }
        }
        println!("systems: &{systems:?},");
        jillclimb_layout_source::emit(&numbers);
        let named = currencies(&numbers, &digits);
        if field == "en" {
            canonical = named;
        }
        width = width.max(measures.emit());
        println!("}},");
    }
    assert!(!canonical.is_empty());
    println!("}}, width: {width}, canonical: &{canonical:?} }}");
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

fn currencies<'a>(sources: &[&'a str], digits: &BTreeMap<&'a str, u8>) -> Vec<&'a str> {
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
    let mut named = Vec::new();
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
        let display = display.as_deref();
        if display.is_some() {
            named.push(code);
        }
        let other = name(Some("other"));
        let other = other.as_deref().or(display).unwrap_or(code);
        let forms =
            jillclimb_locale_source::forms(other, |count| name(Some(count)), |v| format!("{v:?}"));
        let count = digits.get(code).copied().unwrap_or(2);
        println!(
            "Currency {{ code: {code:?}, digits: {count}, symbol: {symbol:?}, narrow: {narrow:?}, forms: {forms}, display: {display:?} }},"
        );
    }
    println!("],");
    named
}
