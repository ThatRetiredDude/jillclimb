//! Generate `RegExp` property aliases, intervals and emoji sequences from pinned UCD data.

#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::path::Path;

const LAST: u32 = 0x10_ffff;

// ECMA-262 UnicodeMatchProperty. Only the spellings in its tables are legal.
const BINARY: &[(&str, &str)] = &[
    ("ASCII", "ASCII"),
    ("ASCII_Hex_Digit", "AHex"),
    ("Alphabetic", "Alpha"),
    ("Any", "Any"),
    ("Assigned", "Assigned"),
    ("Bidi_Control", "Bidi_C"),
    ("Bidi_Mirrored", "Bidi_M"),
    ("Case_Ignorable", "CI"),
    ("Cased", "Cased"),
    ("Changes_When_Casefolded", "CWCF"),
    ("Changes_When_Casemapped", "CWCM"),
    ("Changes_When_Lowercased", "CWL"),
    ("Changes_When_NFKC_Casefolded", "CWKCF"),
    ("Changes_When_Titlecased", "CWT"),
    ("Changes_When_Uppercased", "CWU"),
    ("Dash", "Dash"),
    ("Default_Ignorable_Code_Point", "DI"),
    ("Deprecated", "Dep"),
    ("Diacritic", "Dia"),
    ("Emoji", "Emoji"),
    ("Emoji_Component", "EComp"),
    ("Emoji_Modifier", "EMod"),
    ("Emoji_Modifier_Base", "EBase"),
    ("Emoji_Presentation", "EPres"),
    ("Extended_Pictographic", "ExtPict"),
    ("Extender", "Ext"),
    ("Grapheme_Base", "Gr_Base"),
    ("Grapheme_Extend", "Gr_Ext"),
    ("Hex_Digit", "Hex"),
    ("IDS_Binary_Operator", "IDSB"),
    ("IDS_Trinary_Operator", "IDST"),
    ("ID_Continue", "IDC"),
    ("ID_Start", "IDS"),
    ("Ideographic", "Ideo"),
    ("Join_Control", "Join_C"),
    ("Logical_Order_Exception", "LOE"),
    ("Lowercase", "Lower"),
    ("Math", "Math"),
    ("Noncharacter_Code_Point", "NChar"),
    ("Pattern_Syntax", "Pat_Syn"),
    ("Pattern_White_Space", "Pat_WS"),
    ("Quotation_Mark", "QMark"),
    ("Radical", "Radical"),
    ("Regional_Indicator", "RI"),
    ("Sentence_Terminal", "STerm"),
    ("Soft_Dotted", "SD"),
    ("Terminal_Punctuation", "Term"),
    ("Unified_Ideograph", "UIdeo"),
    ("Uppercase", "Upper"),
    ("Variation_Selector", "VS"),
    ("White_Space", "space"),
    ("XID_Continue", "XIDC"),
    ("XID_Start", "XIDS"),
];

const STRINGS: &[&str] = &[
    "Basic_Emoji",
    "Emoji_Keycap_Sequence",
    "RGI_Emoji_Modifier_Sequence",
    "RGI_Emoji_Flag_Sequence",
    "RGI_Emoji_Tag_Sequence",
    "RGI_Emoji_ZWJ_Sequence",
    "RGI_Emoji",
];

#[derive(Default)]
struct Tables {
    expressions: BTreeMap<String, u16>,
    ranges: Vec<Vec<(u32, u32)>>,
    sequences: BTreeMap<Vec<u16>, (u16, bool)>,
    first_string: u16,
}

impl Tables {
    fn new(aliases: &str) -> Self {
        let mut tables = Self::default();
        for &(name, alias) in BINARY {
            tables.property(&[""], &[name, alias]);
        }
        for row in rows(aliases) {
            match row[0] {
                "gc" => tables.property(&["", "gc=", "General_Category="], &row[1..]),
                "sc" => {
                    tables.property(&["sc=", "Script="], &row[1..]);
                    tables.property(&["scx=", "Script_Extensions="], &row[1..]);
                }
                _ => {}
            }
        }
        tables.first_string = u16::try_from(tables.ranges.len()).unwrap();
        for &name in STRINGS {
            tables.property(&[""], &[name]);
        }
        tables
    }

    fn property(&mut self, prefixes: &[&str], values: &[&str]) {
        let id = u16::try_from(self.ranges.len()).unwrap();
        self.ranges.push(Vec::new());
        for prefix in prefixes {
            for value in values {
                assert!(
                    !value.is_empty()
                        && value
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b == b'_')
                );
                if let Some(previous) = self.expressions.insert(format!("{prefix}{value}"), id) {
                    assert_eq!(previous, id, "ambiguous {prefix}{value}");
                }
            }
        }
    }

    fn add(&mut self, name: &str, range: (u32, u32)) {
        assert!(range.0 <= range.1 && range.1 <= LAST);
        self.ranges[usize::from(self.expressions[name])].push(range);
    }

    fn binary(&mut self, input: &str) {
        for row in rows(input) {
            if BINARY
                .binary_search_by_key(&row[1], |&(name, _)| name)
                .is_ok()
            {
                self.add(row[1], span(row[0]));
            }
        }
    }

    fn categories(&mut self, data: &str) {
        self.add("Any", (0, LAST));
        self.add("ASCII", (0, 127));
        let mut next = 0;
        let mut rows = rows(data);
        while let Some(row) = rows.next() {
            let start = hex(row[0]);
            assert!(next <= start);
            if next < start {
                self.category("Cn", (next, start - 1));
            }
            let end = if let Some(stem) = row[1].strip_suffix(", First>") {
                let last = rows.next().unwrap();
                assert_eq!(last[1].strip_suffix(", Last>"), Some(stem));
                assert_eq!(last[2], row[2]);
                assert_eq!(last[9], row[9]);
                hex(last[0])
            } else {
                start
            };
            self.category(row[2], (start, end));
            if row[9] == "Y" {
                self.add("Bidi_Mirrored", (start, end));
            }
            next = end + 1;
        }
        if next <= LAST {
            self.category("Cn", (next, LAST));
        }
    }

    fn category(&mut self, name: &str, range: (u32, u32)) {
        self.add(name, range);
        self.add(&name[..1], range);
        if matches!(name, "Lu" | "Ll" | "Lt") {
            self.add("LC", range);
        }
        if name != "Cn" {
            self.add("Assigned", range);
        }
    }

    fn scripts(&mut self, scripts: &str, extensions: &str) {
        let mut defaults = vec![Some("Unknown"); LAST as usize + 1];
        for row in rows(scripts) {
            let (start, end) = span(row[0]);
            defaults[start as usize..=end as usize].fill(Some(row[1]));
        }
        self.script_ranges("sc", &defaults);
        // An explicit Script_Extensions value replaces the singleton Script value.
        for row in rows(extensions) {
            let (start, end) = span(row[0]);
            defaults[start as usize..=end as usize].fill(None);
            for name in row[1].split_ascii_whitespace() {
                self.add(&format!("scx={name}"), (start, end));
            }
        }
        self.script_ranges("scx", &defaults);
    }

    fn script_ranges(&mut self, property: &str, defaults: &[Option<&str>]) {
        let mut start = 0;
        for run in defaults.chunk_by(|a, b| a == b) {
            let next = start + u32::try_from(run.len()).unwrap();
            if let Some(name) = run[0] {
                self.add(&format!("{property}={name}"), (start, next - 1));
            }
            start = next;
        }
    }

    fn emoji(&mut self, input: &str, equivalents: &BTreeMap<char, Vec<char>>) {
        for row in rows(input) {
            let id = self.expressions[row[1]];
            assert!(id >= self.first_string);
            if !row[0].contains(' ') {
                let range = span(row[0]);
                self.add(row[1], range);
                self.add("RGI_Emoji", range);
                continue;
            }
            let exact: Vec<_> = row[0].split_ascii_whitespace().map(scalar).collect();
            let mut variants = vec![exact.clone()];
            for (index, ch) in exact.iter().enumerate() {
                let Some(group) = equivalents.get(ch) else {
                    continue;
                };
                for i in 0..variants.len() {
                    for other in group {
                        if other != ch {
                            let mut variant = variants[i].clone();
                            variant[index] = *other;
                            variants.push(variant);
                        }
                    }
                }
            }
            for variant in variants {
                let units = variant.iter().collect::<String>().encode_utf16().collect();
                // The constituent RGI properties are disjoint, even after simple folding.
                assert!(
                    self.sequences
                        .insert(units, (id, variant != exact))
                        .is_none()
                );
            }
        }
    }

    fn emit(&mut self) {
        let len = self.expressions.keys().map(String::len).max().unwrap();
        let units = self.sequences.keys().map(Vec::len).max().unwrap();
        println!("Tables {{");
        println!("max_expression_len: {len},");
        println!("max_sequence_units: {units},");
        println!("first_string: {},", self.first_string);
        println!("rgi_emoji: {},", self.expressions["RGI_Emoji"]);
        println!("expressions: &[");
        for (name, id) in &self.expressions {
            println!("({name:?}, {id}),");
        }
        println!("], ranges: &[");
        for (name, _) in BINARY {
            assert!(
                !self.ranges[usize::from(self.expressions[*name])].is_empty(),
                "{name}"
            );
        }
        for ranges in &mut self.ranges {
            ranges.sort_unstable();
            ranges.dedup_by(|later, earlier| {
                if later.0 > earlier.1 + 1 {
                    return false;
                }
                earlier.1 = earlier.1.max(later.1);
                true
            });
            println!("&[");
            for &(lo, hi) in ranges.iter() {
                println!(
                    "(0x{:x}_{:04x}, 0x{:x}_{:04x}),",
                    lo >> 16,
                    lo & 0xffff,
                    hi >> 16,
                    hi & 0xffff,
                );
            }
            println!("],");
        }
        println!("], sequences: &[");
        for (units, (property, case_variant)) in &self.sequences {
            println!(
                "Sequence {{ units: &{units:?}, property: {property}, case_variant: {case_variant} }},"
            );
        }
        println!("],");
        println!("}}");
    }
}

fn rows(input: &str) -> impl Iterator<Item = Vec<&str>> {
    input.lines().filter_map(|line| {
        let fields = line.split('#').next()?.trim();
        if fields.is_empty() {
            return None;
        }
        Some(fields.split(';').map(str::trim).collect())
    })
}

fn hex(digits: &str) -> u32 {
    u32::from_str_radix(digits, 16).unwrap()
}

fn span(field: &str) -> (u32, u32) {
    let (start, end) = field.split_once("..").unwrap_or((field, field));
    (hex(start), hex(end))
}

fn scalar(field: &str) -> char {
    char::from_u32(hex(field)).unwrap()
}

fn equivalents(case_folding: &str) -> BTreeMap<char, Vec<char>> {
    let mut groups = BTreeMap::new();
    for row in rows(case_folding) {
        if matches!(row[1], "C" | "S") {
            let key = scalar(row[2]);
            groups
                .entry(key)
                .or_insert_with(|| vec![key])
                .push(scalar(row[0]));
        }
    }
    let mut result = BTreeMap::new();
    for group in groups.into_values() {
        for &ch in &group {
            assert!(result.insert(ch, group.clone()).is_none());
        }
    }
    result
}

fn main() {
    let mut files = BTreeMap::new();
    for arg in env::args_os().skip(1) {
        let path = Path::new(&arg);
        let name = path.file_name().unwrap().to_str().unwrap().to_owned();
        files.insert(name, fs::read_to_string(path).unwrap());
    }
    let mut tables = Tables::new(&files["PropertyValueAliases.txt"]);
    tables.categories(&files["UnicodeData.txt"]);
    tables.scripts(&files["Scripts.txt"], &files["ScriptExtensions.txt"]);
    for file in [
        "PropList.txt",
        "DerivedCoreProperties.txt",
        "DerivedNormalizationProps.txt",
        "emoji-data.txt",
    ] {
        tables.binary(&files[file]);
    }
    let equivalents = equivalents(&files["CaseFolding.txt"]);
    tables.emoji(&files["emoji-sequences.txt"], &equivalents);
    tables.emoji(&files["emoji-zwj-sequences.txt"], &equivalents);
    tables.emit();
}
