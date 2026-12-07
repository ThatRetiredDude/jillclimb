//! Compile the pinned LDML rules to immutable disjunctions of relations.
#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::{env, fs};

use jillclimb_cldr_xml::{Element, select, without_comments};

const CATEGORIES: [&str; 6] = ["zero", "one", "two", "few", "many", "other"];
const MILLION: u32 = 1_000_000;

fn main() {
    let mut files = env::args().skip(1);
    let mut xml = || without_comments(&fs::read_to_string(files.next().unwrap()).unwrap());
    println!("{{");
    let cardinal = groups(&xml(), "C", "pluralRules", rules);
    let ordinal = groups(&xml(), "O", "pluralRules", rules);
    let ranges = groups(&xml(), "R", "pluralRanges", ranges);
    assert!(
        ordinal
            .keys()
            .chain(ranges.keys())
            .all(|name| cardinal.contains_key(name))
    );

    let mut locales = BTreeMap::new();
    for (name, rules) in &cardinal {
        let units: Vec<_> = name.encode_utf16().collect();
        if name == "root"
            || !jillclimb_canonical_tag::is_canonical(&units, || Ok::<_, ()>(())).unwrap()
        {
            continue;
        }
        let base = name.split('-').next().unwrap();
        assert!(cardinal.contains_key(base));
        let ord = ordinal
            .get(name)
            .or_else(|| ordinal.get(base))
            .unwrap_or(&ordinal["root"]);
        let pairs = ranges
            .get(name)
            .or_else(|| ranges.get(base))
            .map_or("&[]", String::as_str);
        locales.insert(name.as_str(), format!(
            "Locale(&Language {{name: {name:?}, cardinal: {rules}, ordinal: {ord}, ranges: {pairs}}})"
        ));
    }
    println!("Data {{ english: {}, locales: &[", locales["en"]);
    for entry in locales.values() {
        println!("{entry},");
    }
    println!("]}} }}");
}

fn groups(
    xml: &str,
    prefix: &str,
    element: &str,
    emit: fn(Element<'_>, &str),
) -> BTreeMap<String, String> {
    let mut locales = BTreeMap::new();
    for (index, group) in select(xml, element).enumerate() {
        let key = format!("{prefix}{index}");
        emit(group, &key);
        for name in group.attr("locales").unwrap().split_whitespace() {
            assert!(
                locales
                    .insert(name.replace('_', "-"), key.clone())
                    .is_none()
            );
        }
    }
    locales
}

fn category(name: &str) -> &'static str {
    match name {
        "zero" => "Category::Zero",
        "one" => "Category::One",
        "two" => "Category::Two",
        "few" => "Category::Few",
        "many" => "Category::Many",
        "other" => "Category::Other",
        _ => panic!("unknown plural category {name}"),
    }
}

fn rules(group: Element<'_>, key: &str) {
    let mut present = BTreeSet::new();
    println!("const {key}: &Rules = &Rules {{ clauses: &[");
    for rule in select(group.body(), "pluralRule") {
        let name = rule.attr("count").unwrap();
        let result = category(name);
        assert!(present.insert(name));
        let condition = rule.body().split('@').next().unwrap().trim();
        assert_eq!(condition.is_empty(), name == "other");
        if name == "other" {
            continue;
        }
        for clause in condition.split(" or ") {
            println!("Clause {{category: {result}, tests: &[");
            for term in clause.split(" and ") {
                relation(term);
            }
            println!("]}},");
        }
    }
    assert!(present.contains("other"));
    println!("], categories: &[");
    for name in CATEGORIES {
        if present.contains(name) {
            println!("{},", category(name));
        }
    }
    println!("]}};");
}

fn relation(term: &str) {
    let mut tokens = term.split_whitespace();
    let operand = tokens.next().unwrap();
    assert!(matches!(operand, "n" | "i" | "f" | "t" | "v" | "e"));
    let operand = operand.to_ascii_uppercase();
    let mut op = tokens.next().unwrap();
    let mut modulus = 0;
    if op == "%" {
        modulus = tokens.next().unwrap().parse().unwrap();
        assert!(modulus != 0 && MILLION.is_multiple_of(modulus));
        op = tokens.next().unwrap();
    }
    assert!(matches!(op, "=" | "!="));
    let negated = op == "!=";
    let modulus = literal(modulus);
    println!(
        "Relation {{operand: Operand::{operand}, modulus: {modulus}, negated: {negated}, values: &["
    );
    for item in tokens.next().unwrap().split(',') {
        let (low, high) = item.split_once("..").unwrap_or((item, item));
        let low: u32 = low.parse().unwrap();
        let high: u32 = high.parse().unwrap();
        assert!(low <= high && high < MILLION);
        println!("({}, {}),", literal(low), literal(high));
    }
    assert!(tokens.next().is_none());
    println!("]}},");
}

fn literal(n: u32) -> String {
    if n == MILLION {
        "MILLION".into()
    } else if n >= 1000 {
        format!("{}_{:03}", n / 1000, n % 1000)
    } else {
        n.to_string()
    }
}

fn ranges(group: Element<'_>, key: &str) {
    let mut seen = BTreeSet::new();
    println!("const {key}: &[(Category,Category,Category)] = &[");
    for pair in select(group.body(), "pluralRange") {
        let start = category(pair.attr("start").unwrap());
        let end = category(pair.attr("end").unwrap());
        assert!(seen.insert((start, end)));
        let result = category(pair.attr("result").unwrap());
        println!("({start}, {end}, {result}),");
    }
    println!("];");
}
