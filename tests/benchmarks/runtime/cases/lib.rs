//! Each module family keeps its program beside its input recipe and pins.
//! Use `source.js.in` for `@name@` substitutions and `source.raw.js` when formatting
//! would change measured bytes. A single module without calls or initial
//! state can omit inputs.rs. JSON loads have no guest program.
//!
//! The first column of pins.tsv fixes the shard assignment across directory
//! moves. The remaining columns form the manifest row parsed below. Digests
//! cover the entire fixture, including host expectations and lazy replies.
//!
//! For example, `modules/settled` defines one program. Its recipe varies
//! the batch size and rejects the second request. Its pins keep each size
//! independently selectable and comparable with saved runs.
//!
//! Give new cases consecutive ordinals and update the expected corpus totals
//! below. These checks catch a family dropped entirely from the Bazel glob.
#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::Path;
use std::slice;
use std::sync::LazyLock;

use jillclimb_sha256::Sha256;

const PIN_HEADER: &str = "ordinal\tcase\tgroup\tsource_bytes\tbindings\tcalls\toverlap\tinitial_bytes\targ_bytes\treply_bytes\tfixture_sha256\toutput_sha256";
const TYPICAL_BINDINGS: usize = 192;
const SCRIPTED_CALLS: usize = 376;
const COUNTS: [(Group, usize); 4] = [
    (Group::Json, 30),
    (Group::Typical, 114),
    (Group::Control, 15),
    (Group::Stress, 27),
];

include!("index.rs");

pub struct Case {
    pub family: &'static str,
    pub source: Option<Source>,
    pub manifest_row: &'static str,
    pub name: &'static str,
    pub group: Group,
    pub source_bytes: usize,
    pub bindings: usize,
    pub calls: usize,
    pub overlap: usize,
    pub initial_bytes: usize,
    pub arg_bytes: usize,
    pub reply_bytes: usize,
    pub digest: &'static str,
    pub output: &'static str,
}

impl Case {
    pub fn all() -> slice::Iter<'static, Self> {
        static CASES: LazyLock<Vec<Case>> = LazyLock::new(inventory);
        CASES.iter()
    }

    #[must_use]
    pub const fn is_json(&self) -> bool {
        matches!(self.group, Group::Json)
    }

    #[must_use]
    pub fn detail(&self) -> String {
        let Self {
            group,
            bindings,
            calls,
            overlap,
            initial_bytes,
            arg_bytes,
            reply_bytes,
            digest,
            ..
        } = self;
        format!(
            "{group} bindings={bindings} calls={calls} overlap={overlap} initial={initial_bytes} args={arg_bytes} replies={reply_bytes} sha256={digest}"
        )
    }

    /// # Errors
    /// Propagates read failures and rejects bytes that differ from the pin.
    pub fn read(&self, path: &Path) -> Result<Vec<u8>, String> {
        let input = std::fs::read(path).map_err(|e| e.to_string())?;
        if digest(&input) != self.digest {
            return Err(format!(
                "wrong fixture digest for {} ({} source bytes, {})",
                self.name,
                self.source_bytes,
                self.detail()
            ));
        }
        Ok(input)
    }
}

impl fmt::Display for Case {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name)
    }
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum Group {
    Control,
    Json,
    Stress,
    Typical,
}

impl fmt::Display for Group {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Control => "control",
            Self::Json => "json",
            Self::Stress => "stress",
            Self::Typical => "typical",
        })
    }
}

#[derive(Clone, Copy)]
pub enum Source {
    Literal(&'static str),
    Template(&'static str),
}

struct Family {
    directory: &'static str,
    source: Option<Source>,
    pins: &'static str,
}

impl Family {
    fn case(&self, row: &'static str) -> Case {
        let fields: Vec<_> = row.split('\t').collect();
        let &[
            name,
            group,
            size,
            bindings,
            calls,
            peak,
            initial,
            args,
            replies,
            digest,
            output,
        ] = fields.as_slice()
        else {
            panic!("invalid pin in {} ({row})", self.directory);
        };
        assert!(
            !name.is_empty()
                && name
                    .bytes()
                    .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'-')),
            "invalid case name {name:?}"
        );
        let kind = self.directory.split_once('/').unwrap().0;
        let group = match (kind, group) {
            ("json", "json") => Group::Json,
            ("modules", "typical") => Group::Typical,
            ("modules", "control") => Group::Control,
            ("stress", "stress") => Group::Stress,
            _ => panic!("wrong group for {name} in {}", self.directory),
        };
        let number = |s: &str| {
            s.parse()
                .unwrap_or_else(|_| panic!("invalid measurement {s:?} in pin for {name}"))
        };
        Case {
            family: self.directory,
            source: self.source,
            manifest_row: row,
            name,
            group,
            digest,
            output,
            source_bytes: number(size),
            bindings: number(bindings),
            calls: number(calls),
            overlap: number(peak),
            initial_bytes: number(initial),
            arg_bytes: number(args),
            reply_bytes: number(replies),
        }
    }
}

#[must_use]
pub fn digest(bytes: &[u8]) -> String {
    let mut hash = Sha256::new();
    hash.update(bytes);
    hash.finish()
}

fn inventory() -> Vec<Case> {
    let mut ordered = BTreeMap::new();
    let mut names = BTreeSet::new();
    let mut counts = BTreeMap::<_, usize>::new();
    let mut calls = 0;
    for family in FAMILIES {
        let mut pins = family.pins.lines().peekable();
        assert_eq!(
            pins.next(),
            Some(PIN_HEADER),
            "wrong pin columns in {}",
            family.directory
        );
        assert!(pins.peek().is_some(), "empty pins in {}", family.directory);
        for row in pins {
            let (ordinal, row) = row.split_once('\t').expect("missing case ordinal");
            let ordinal: usize = ordinal.parse().expect("invalid case ordinal");
            let case = family.case(row);
            assert!(names.insert(case.name), "duplicate case {}", case.name);
            *counts.entry(case.group).or_default() += 1;
            if matches!(case.group, Group::Typical | Group::Control) {
                calls += case.calls;
            }
            if case.group == Group::Typical && case.calls != 0 {
                assert_eq!(
                    case.bindings, TYPICAL_BINDINGS,
                    "wrong catalog for {}",
                    case.name
                );
            }
            assert!(
                ordered.insert(ordinal, case).is_none(),
                "duplicate ordinal {ordinal}"
            );
        }
    }
    assert_eq!(counts, BTreeMap::from(COUNTS), "incomplete case inventory");
    assert_eq!(calls, SCRIPTED_CALLS);
    assert!(
        ordered.keys().copied().eq(0..ordered.len()),
        "missing case ordinal"
    );
    ordered.into_values().collect()
}
