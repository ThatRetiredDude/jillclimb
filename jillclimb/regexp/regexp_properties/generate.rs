//! Build exact `RegExp` property aliases from the pinned Unicode Character Database.

#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::env;
use std::fs;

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
    count: u16,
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
        tables.first_string = tables.count;
        for &name in STRINGS {
            tables.property(&[""], &[name]);
        }
        tables
    }

    fn property(&mut self, prefixes: &[&str], values: &[&str]) {
        let id = self.count;
        self.count = id.checked_add(1).expect("too many properties");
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

    fn emit(&self) {
        let len = self.expressions.keys().map(String::len).max().unwrap();
        println!("Tables {{");
        println!("max_expression_len: {len},");
        println!("first_string: {},", self.first_string);
        println!("expressions: &[");
        for (name, id) in &self.expressions {
            println!("({name:?}, {id}),");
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

fn main() {
    let aliases = fs::read_to_string(env::args_os().nth(1).unwrap()).unwrap();
    Tables::new(&aliases).emit();
}
