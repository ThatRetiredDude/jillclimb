//! Extract ordered, two-placeholder list patterns from the pinned LDML.

#![forbid(unsafe_code)]

use std::collections::BTreeSet;
use std::env;

use jillclimb_cldr_xml::select;

fn main() {
    let files = jillclimb_locale_source::load(env::args_os().skip(1));
    println!("Families {{");
    for &(parents, _) in jillclimb_locale_source::SOURCES {
        let mut chain = Vec::new();
        for key in parents.iter().copied().chain(["root"]) {
            if let Some(section) = select(&files[key], "listPatterns").next() {
                chain.push(section.body());
            }
        }
        println!("{}: [", parents[0].to_ascii_lowercase());
        for kind in ["standard", "or", "unit"] {
            println!("[");
            for width in ["", "-short", "-narrow"] {
                let name = format!("{kind}{width}");
                let pattern =
                    ["start", "middle", "end", "2"].map(|part| separator(&chain, &name, part));
                println!("{pattern:?},");
            }
            println!("],");
        }
        println!("],");
    }
    println!("}}");
}

/// Inherit each part independently. A `locale` alias restarts lookup at
/// the most specific locale, even when the alias itself came from root.
fn separator<'a>(chain: &[&'a str], mut name: &'a str, part: &str) -> String {
    let mut seen = BTreeSet::new();
    'lookup: loop {
        assert!(seen.insert(name), "list pattern alias cycle at {name}");
        for source in chain {
            let mut matches = select(source, "listPattern")
                .filter(|entry| entry.attr("type").unwrap_or("standard") == name);
            let Some(pattern) = matches.next() else {
                continue;
            };
            assert!(matches.next().is_none());
            if let Some(alias) = select(pattern.body(), "alias").next() {
                assert_eq!(alias.attr("source"), Some("locale"));
                let path = alias.attr("path").unwrap();
                name = if path == "../listPattern" {
                    "standard"
                } else {
                    path.strip_prefix("../listPattern[@type='")
                        .unwrap()
                        .strip_suffix("']")
                        .unwrap()
                };
                continue 'lookup;
            }
            if let Some(field) = pattern.field("listPatternPart", "type", Some(part)) {
                let literal = field
                    .strip_prefix("{0}")
                    .unwrap()
                    .strip_suffix("{1}")
                    .unwrap();
                assert!(!literal.contains(['{', '}']));
                return literal.to_owned();
            }
        }
        panic!("missing list pattern {name} {part}");
    }
}
