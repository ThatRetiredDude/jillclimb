//! Prepare LDML Annex C alias rules and lookup tables from the CLDR release.

#![forbid(unsafe_code)]

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};
use std::convert::Infallible;
use std::env;
use std::fs;
use std::path::PathBuf;

use language_tag::LanguageTag;

const EMPTY: [u8; 8] = [0; 8];

type Subtag = [u8; 8];

#[derive(Default, Eq, Ord, PartialEq, PartialOrd)]
struct Id {
    base: [Subtag; 3],
    variants: BTreeSet<Subtag>,
}

impl Id {
    fn parse(text: &str) -> Option<Self> {
        let units: Vec<_> = text.replace('_', "-").encode_utf16().collect();
        let tag = LanguageTag::parse(&units, || Ok::<_, Infallible>(())).unwrap()?;
        if !tag.extensions().is_empty() {
            return None;
        }
        let encode = |units: &[u16]| padded(&String::from_utf16(units).unwrap());
        let language = encode(tag.language());
        let mut id = Self {
            base: [
                if language == padded("und") {
                    EMPTY
                } else {
                    language
                },
                tag.script().map_or(EMPTY, encode),
                tag.region().map_or(EMPTY, encode),
            ],
            ..Self::default()
        };
        for variant in tag.variants().split(|&u| u == 0x2d) {
            if !variant.is_empty() {
                id.variants.insert(encode(variant));
            }
        }
        Some(id)
    }

    // Specificity first, then nonempty fields in language/script/region/variant order.
    fn priority(&self) -> Reverse<(usize, [bool; 3], bool)> {
        let present = self.base.map(|part| part != EMPTY);
        let count = present.iter().filter(|&&p| p).count() + self.variants.len();
        Reverse((count, present, !self.variants.is_empty()))
    }

    fn write(&self, names: &[Subtag], out: &mut Vec<u8>) {
        let mut mask = 0u64;
        for name in &self.variants {
            let bit = names.binary_search(name).unwrap();
            mask |= 1u64.checked_shl(u32::try_from(bit).unwrap()).unwrap();
        }
        for subtag in self.base {
            out.extend(subtag);
        }
        out.extend(mask.to_le_bytes());
    }
}

#[derive(Default)]
struct Rules {
    aliases: BTreeMap<Id, Id>,
    choices: BTreeSet<(Subtag, Subtag)>,
    values: BTreeMap<(String, String), String>,
}

impl Rules {
    fn metadata(&mut self, xml: &str) {
        for (kind, attrs) in elements(xml) {
            let prefix = match kind {
                "languageAlias" => "",
                "scriptAlias" | "territoryAlias" | "variantAlias" => "und-",
                "subdivisionAlias" => {
                    let from = attribute(attrs, "type").unwrap();
                    let mut to = attribute(attrs, "replacement")
                        .unwrap()
                        .split_whitespace()
                        .next()
                        .unwrap()
                        .to_ascii_lowercase();
                    if to.len() == 2 {
                        to.push_str("zzzz");
                    }
                    for key in ["rg", "sd"] {
                        self.value(key, from, &to);
                    }
                    continue;
                }
                _ => continue,
            };
            let old = attribute(attrs, "type").unwrap();
            // Legacy aliases that cannot appear in a well-formed Unicode language ID.
            let Some(from) = Id::parse(&format!("{prefix}{old}")) else {
                continue;
            };
            let mut names = attribute(attrs, "replacement").unwrap().split_whitespace();
            let to = Id::parse(&format!("{prefix}{}", names.next().unwrap())).unwrap();
            for alternative in names {
                assert_eq!(kind, "territoryAlias");
                self.choices.insert((padded(old), padded(alternative)));
            }
            assert!(from != to && from != Id::default());
            assert!(self.aliases.insert(from, to).is_none());
        }
    }

    fn keywords(&mut self, xml: &str) {
        let mut key = None;
        for (kind, attrs) in elements(xml) {
            match kind {
                "key" => {
                    // CLDR legacy key aliases are longer than the two-character
                    // ukey/tkey grammar and cannot appear in input.
                    assert!(attribute(attrs, "preferred").is_none());
                    assert!(
                        attribute(attrs, "alias")
                            .is_none_or(|aliases| aliases.split_whitespace().all(|s| s.len() != 2))
                    );
                    key = attribute(attrs, "name");
                }
                "type" => {
                    let key = key.unwrap();
                    let name = attribute(attrs, "name").unwrap();
                    let preferred = attribute(attrs, "preferred").unwrap_or(name);
                    self.value(key, name, preferred);
                    for alias in attribute(attrs, "alias").unwrap_or("").split_whitespace() {
                        self.value(key, alias, preferred);
                    }
                }
                _ => {}
            }
        }
    }

    fn value(&mut self, key: &str, from: &str, to: &str) {
        if from.eq_ignore_ascii_case(to) || !well_formed_type(from) {
            return;
        }
        assert!(well_formed_type(to));
        let pair = (key.to_ascii_lowercase(), from.to_ascii_lowercase());
        let value = to.to_ascii_lowercase();
        if let Some(old) = self.values.insert(pair, value.clone()) {
            assert_eq!(old, value);
        }
    }

    fn likely_regions(&self, xml: &str) -> Vec<u8> {
        let alternatives: BTreeSet<_> = self.choices.iter().map(|&(_, region)| region).collect();
        let mut likely = BTreeMap::new();
        for (kind, attrs) in elements(xml) {
            if kind != "likelySubtag" {
                continue;
            }
            let from = Id::parse(attribute(attrs, "from").unwrap()).unwrap();
            let to = Id::parse(attribute(attrs, "to").unwrap()).unwrap();
            let [language, script, region] = from.base;
            let [_, _, target] = to.base;
            if region == EMPTY && (script != EMPTY || alternatives.contains(&target)) {
                // Preserve every script override, even those ruling out an alternative.
                assert!(likely.insert((language, script), target).is_none());
            }
        }
        let mut bytes = Vec::new();
        for ((language, script), region) in likely {
            bytes.extend(language);
            bytes.extend(script);
            bytes.extend(region);
        }
        bytes
    }

    // Every compound substitution consumes variants that cannot be reintroduced,
    // or removes a match at the first significant base field. Between variant
    // substitutions, changes to later base fields cannot undo that progress.
    fn check_progress(&self) {
        let mut names = BTreeSet::new();
        let mut fields = BTreeSet::new();
        for from in self.aliases.keys() {
            if from.variants.is_empty() {
                let i = from.base.iter().position(|&v| v != EMPTY).unwrap();
                fields.insert((i, from.base[i]));
            }
            names.extend(from.variants.iter().copied());
        }
        for (from, to) in &self.aliases {
            assert!(to.variants.is_disjoint(&names));
            if from.variants.is_empty() {
                let i = from.base.iter().position(|&v| v != EMPTY).unwrap();
                assert!(to.variants.is_empty());
                assert!(to.base[..i].iter().all(|&v| v == EMPTY));
                assert!(to.base[i] != EMPTY && !fields.contains(&(i, to.base[i])));
            }
        }
        for (_, alternative) in &self.choices {
            assert!(!fields.contains(&(2, *alternative)));
        }
    }

    fn write(self, directory: PathBuf, likely: &str) {
        self.check_progress();
        fs::write(directory.join("likely.bin"), self.likely_regions(likely)).unwrap();
        let mut choices = Vec::new();
        for (from, alternative) in self.choices {
            choices.extend(from);
            choices.extend(alternative);
        }
        fs::write(directory.join("choices.bin"), choices).unwrap();
        let mut values = Vec::new();
        for ((key, from), to) in &self.values {
            assert!(!self.values.contains_key(&(key.clone(), to.clone())));
            for part in [key, from, to] {
                values.extend(padded::<24>(part));
            }
        }
        fs::write(directory.join("values.bin"), values).unwrap();

        let mut variants = BTreeSet::new();
        for (from, to) in &self.aliases {
            variants.extend(&from.variants);
            variants.extend(&to.variants);
        }
        let variants: Vec<Subtag> = variants.into_iter().collect();
        fs::write(directory.join("variants.bin"), variants.as_flattened()).unwrap();

        let mut singles = Vec::new();
        let mut compounds = Vec::new();
        for (from, to) in self.aliases {
            let Reverse((count, _, _)) = from.priority();
            if count == 1 && from.variants.is_empty() {
                from.write(&variants, &mut singles);
                to.write(&variants, &mut singles);
            } else {
                compounds.push((from, to));
            }
        }
        // BTreeMap order gives the final lexicographic tiebreaker. Sorting
        // stably retains it and puts variant-only singletons at the end.
        compounds.sort_by_key(|(from, _)| from.priority());
        let mut compound = Vec::new();
        for (from, to) in compounds {
            from.write(&variants, &mut compound);
            to.write(&variants, &mut compound);
        }
        fs::write(directory.join("single.bin"), singles).unwrap();
        fs::write(directory.join("compound.bin"), compound).unwrap();
    }
}

fn main() {
    let mut args = env::args_os().skip(1);
    let directory = PathBuf::from(args.next().unwrap());
    let metadata = fs::read_to_string(args.next().unwrap()).unwrap();
    let likely = fs::read_to_string(args.next().unwrap()).unwrap();
    let mut rules = Rules::default();
    rules.metadata(&metadata);
    for file in args {
        rules.keywords(&fs::read_to_string(file).unwrap());
    }
    rules.write(directory, &likely);
}

fn padded<const N: usize>(text: &str) -> [u8; N] {
    assert!(text.is_ascii());
    let mut raw = [0; N];
    raw[..text.len()].copy_from_slice(text.as_bytes());
    raw.make_ascii_lowercase();
    raw
}

fn well_formed_type(text: &str) -> bool {
    text.split('-')
        .all(|s| (3..=8).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_alphanumeric()))
}

// CLDR uses double-quoted attributes. Read only literal start tags and
// their attributes, never external entities, DTDs, or commented-out rules.
fn elements(mut xml: &str) -> impl Iterator<Item = (&str, &str)> {
    std::iter::from_fn(move || {
        loop {
            let (_, start) = xml.split_once('<')?;
            if start.starts_with("!--") {
                xml = start.split_once("-->").unwrap().1;
                continue;
            }
            let (tag, rest) = start.split_once('>').unwrap();
            xml = rest;
            if let Some(parts) = tag.split_once(char::is_whitespace) {
                return Some(parts);
            }
        }
    })
}

fn attribute<'a>(mut attrs: &'a str, key: &str) -> Option<&'a str> {
    while let Some((name, value)) = attrs.split_once("=\"") {
        let (text, rest) = value.split_once('"').unwrap();
        if name.trim() == key {
            return Some(text);
        }
        attrs = rest;
    }
    None
}
