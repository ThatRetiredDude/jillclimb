//! Materialize ECMA-402 named time zone records from the default tzdb inputs.
#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::{env, fs};

use jillclimb_cldr_xml::{attribute, elements};

struct Sources<'a> {
    names: BTreeMap<&'a str, &'a str>,
    territories: BTreeMap<&'a str, BTreeSet<&'a str>>,
    country: BTreeMap<&'a str, &'a str>,
    historical: BTreeMap<&'a str, &'a str>,
}

impl<'a> Sources<'a> {
    fn read(cldr: &'a str, tab: &'a str, back: &'a str, sources: &'a [String]) -> Self {
        let mut names = BTreeMap::new();
        for source in sources {
            for line in source.lines() {
                let mut fields = line.split_ascii_whitespace();
                let pair = match fields.next() {
                    Some("Zone") => {
                        let name = fields.next().unwrap();
                        (name, name)
                    }
                    Some("Link") => {
                        let target = fields.next().unwrap();
                        (fields.next().unwrap(), target)
                    }
                    _ => continue,
                };
                assert!(pair.0.is_ascii());
                assert!(names.insert(pair.0, pair.1).is_none());
            }
        }
        let mut country = BTreeMap::new();
        let mut territories: BTreeMap<_, BTreeSet<_>> = BTreeMap::new();
        for row in tab
            .lines()
            .filter(|line| !line.is_empty() && !line.starts_with('#'))
        {
            let mut fields = row.split_ascii_whitespace();
            let code = fields.next().unwrap();
            let name = fields.nth(1).unwrap();
            assert!(code.len() == 2 && code.bytes().all(|b| b.is_ascii_uppercase()));
            assert!(names.contains_key(name));
            assert!(country.insert(name, code).is_none());
            territories.entry(code).or_default().insert(name);
        }
        // Associate a geographic Link with its own country through CLDR,
        // even when its default tzdb target is in another country.
        for (_, attrs) in elements(cldr).filter(|(element, _)| *element == "type") {
            let Some(aliases) = attribute(attrs, "alias") else {
                continue;
            };
            let Some(region) = aliases
                .split_ascii_whitespace()
                .find_map(|n| country.get(n).copied())
            else {
                continue;
            };
            for alias in aliases.split_ascii_whitespace() {
                if let Some(old) = country.insert(alias, region) {
                    assert_eq!(region, old);
                }
            }
        }
        let mut historical = BTreeMap::new();
        for line in back.lines() {
            let line = line.strip_prefix("#PACKRATLIST zone.tab ").unwrap_or(line);
            let mut fields = line.split_ascii_whitespace();
            if fields.next() == Some("Link") {
                let target = fields.next().unwrap();
                let name = fields.next().unwrap();
                assert!(names.contains_key(target) && names.contains_key(name));
                assert!(historical.insert(name, target).is_none());
            }
        }
        Self {
            names,
            country,
            territories,
            historical,
        }
    }

    fn primary(&self, name: &'a str) -> &'a str {
        let target = self.names[name];
        // All Links in this release point directly to a Zone.
        assert_eq!(self.names[target], target);
        if matches!(target, "GMT" | "Etc/GMT" | "Etc/UTC") {
            return "UTC";
        }
        if target == name || target.starts_with("Etc/") {
            return target;
        }
        // CLDR lists the legacy POSIX names without a territory.
        // Geographic links still require a known country.
        let Some(&region) = self.country.get(name) else {
            assert!(!name.contains('/') && name.bytes().any(|b| b.is_ascii_digit()));
            return target;
        };
        let local = &self.territories[region];
        if local.contains(name) {
            return name;
        }
        if region == self.country[target] {
            return target;
        }
        if local.len() == 1 {
            return local.first().unwrap();
        }
        let primary = self.historical[name];
        assert!(local.contains(primary));
        primary
    }

    fn write(&self) {
        let mut ordered = Vec::new();
        let mut primary = BTreeSet::new();
        for &name in self.names.keys() {
            ordered.push(name);
            let target = self.primary(name);
            assert_eq!(self.primary(target), target);
            primary.insert(target);
        }
        ordered.sort_by_cached_key(|name| name.to_ascii_lowercase());
        assert!(ordered.windows(2).all(|p| !p[0].eq_ignore_ascii_case(p[1])));
        let tokens: BTreeMap<_, _> = ordered
            .iter()
            .enumerate()
            .map(|(index, &name)| (name, u16::try_from(index).unwrap()))
            .collect();
        let width = ordered.iter().map(|s| s.len()).max().unwrap();
        let keys: Vec<_> = ordered
            .iter()
            .copied()
            .filter(|name| primary.contains(name))
            .collect();
        // Each generated history and label identifies the source zone. Match
        // complete rows by name so that even a permutation is rejected.
        println!("#[macro_export]");
        println!("macro_rules! zone_table {{ (");
        for (token, name) in keys.iter().enumerate() {
            println!("{name:?} => $z{token}:expr,");
        }
        println!(") => {{ [");
        for token in 0..keys.len() {
            println!("$z{token},");
        }
        println!("] }}; }}");
        println!("const PRIMARY_COUNT: usize = {};", keys.len());
        println!("const COUNT: usize = {};", ordered.len());
        println!(
            "const TABLES: Tables = Tables {{ width:{width}, utc: Zone(Index::Z{}), identifiers:&[",
            tokens["UTC"]
        );
        for name in ordered {
            let target = self.primary(name);
            println!(
                "Identity {{ name: {name:?}, zone: Zone(Index::Z{}), primary: Primary(Resolved::Z{}) }},",
                tokens[name], tokens[target]
            );
        }
        println!("], primary:&[");
        for name in primary {
            println!("{name:?},");
        }
        println!("], territories:&[");
        for (&region, names) in &self.territories {
            println!("(*b{region:?}, &[");
            for &name in names {
                assert_eq!(self.primary(name), name);
                println!("{name:?},");
            }
            println!("]),");
        }
        println!("] }};");
        println!("zones! {{");
        for index in 0..tokens.len() {
            println!("Z{index} = {index},");
        }
        println!("}}");
        println!("primaries! {{");
        for (index, name) in keys.iter().enumerate() {
            println!("Z{} = {index},", tokens[name]);
        }
        println!("}}");
    }
}

fn main() {
    let inputs: Vec<_> = env::args_os()
        .skip(1)
        .map(|p| fs::read_to_string(p).unwrap())
        .collect();
    let [cldr, tab, back, sources @ ..] = inputs.as_slice() else {
        panic!("expected timezone.xml, zone.tab and backzone")
    };
    Sources::read(cldr, tab, back, sources).write();
}
