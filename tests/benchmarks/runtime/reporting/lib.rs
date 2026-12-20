//! Compare per-case medians. Each non-control case contributes one ratio
//! per measured phase, regardless of repeat count or shard assignment.
#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::fmt::{self, Write as _};
use std::path::Path;

use anyhow::{Context as _, Result, ensure};
use jillclimb_cases::{Case, Group};
use jillclimb_samples::{Costs, Invocation, Metric, Suite};

pub use jillclimb_samples::Layout;

const DIGITS: i32 = 12;
const MAX_REGRESSIONS: usize = 5;
const CASE_COLUMNS: &str = "group\tcase\tsource_bytes\tbindings\tcalls\toverlap\tinitial_bytes\targ_bytes\treply_bytes\trepeats";
const SCORE_COLUMNS: &str =
    "group\treference\tmetric\tcases\tgeomean_ref_over_current\tworst_case\tworst_ratio\n";
const REGRESSION_COLUMNS: &str = "group\tmetric\tcase\tbaseline\tcurrent\tcurrent_over_baseline\n";

/// The three TSV tables produced by a complete comparison.
pub struct Report {
    medians: String,
    scores: String,
    regressions: String,
}

impl Report {
    /// Compare the current invocation with any supplied references.
    ///
    /// # Errors
    /// Returns an error if any invocation is invalid or if the invocations
    /// have different case selections or measurement modes.
    pub fn read(
        current: &Path,
        baseline: Option<&Path>,
        v8: Option<&Path>,
        layout: Option<Layout>,
    ) -> Result<Self> {
        let current = Invocation::read(current, Suite::Jillclimb, layout)?;
        let mut references = Vec::new();
        for (suite, path) in [(Suite::Jillclimb, baseline), (Suite::V8, v8)] {
            if let Some(path) = path {
                let peer = Invocation::read(path, suite, layout)?;
                references.push((suite, peer));
            }
        }
        Self::compare(current, references)
    }

    fn compare(mut current: Invocation, mut references: Vec<(Suite, Invocation)>) -> Result<Self> {
        for (suite, peer) in &references {
            ensure!(
                current.profile == peer.profile && current.cases.keys().eq(peer.cases.keys()),
                "mismatched selection or event mode for {}",
                suite.reference()
            );
        }
        let unit = current.profile.map_or("ns", |_| "Ir");
        let mut medians = CASE_COLUMNS.to_owned();
        for metric in Suite::Jillclimb.metrics() {
            write!(medians, "\t{}", metric.column(unit))?;
        }
        for (suite, _) in &references {
            let label = suite.reference();
            write!(medians, "\t{label}_repeats")?;
            for metric in suite.metrics() {
                write!(medians, "\t{label}_{}", metric.column(unit))?;
            }
            for metric in Metric::phases() {
                write!(medians, "\t{label}_over_current_{}", metric.column(unit))?;
            }
        }
        medians.push('\n');

        let mut groups: BTreeMap<_, Vec<_>> = BTreeMap::new();
        for c in Case::all() {
            let Some(now) = current.cases.remove(c.name) else {
                continue;
            };
            let now = summarize(now);
            write!(medians, "{}\t{}", c.group, c.name)?;
            for size in [
                c.source_bytes,
                c.bindings,
                c.calls,
                c.overlap,
                c.initial_bytes,
                c.arg_bytes,
                c.reply_bytes,
                current.repeats,
            ] {
                write!(medians, "\t{size}")?;
            }
            append_costs(&mut medians, Suite::Jillclimb, &now)?;
            for (suite, peer) in &mut references {
                let other = summarize(
                    peer.cases
                        .remove(c.name)
                        .context("missing reference case")?,
                );
                write!(medians, "\t{}", peer.repeats)?;
                append_costs(&mut medians, *suite, &other)?;
                for &metric in suite.metrics() {
                    let phase = Metric::phases().contains(&metric);
                    if phase {
                        medians.push('\t');
                    }
                    if c.group != Group::Control
                        && let Some(&reference) = other.get(&metric)
                    {
                        let cell = Cell {
                            name: c.name,
                            reference,
                            current: now[&metric],
                        };
                        if phase {
                            medians.push_str(&decimal(cell.speed()));
                        }
                        groups
                            .entry((c.group, *suite, metric))
                            .or_default()
                            .push(cell);
                    }
                }
            }
            medians.push('\n');
        }
        let mut scores = SCORE_COLUMNS.to_owned();
        let mut regressions = REGRESSION_COLUMNS.to_owned();
        for ((group, suite, metric), mut cells) in groups {
            let column = metric.column(unit);
            if Metric::phases().contains(&metric) {
                let mean = geometric_mean(cells.iter().map(Cell::speed));
                let worst = cells
                    .iter()
                    .min_by(|a, b| a.speed().total_cmp(&b.speed()).then(a.name.cmp(b.name)))
                    .expect("nonempty group");
                writeln!(
                    scores,
                    "{group}\t{}\t{column}\t{}\t{}\t{}\t{}",
                    suite.reference(),
                    cells.len(),
                    decimal(mean),
                    worst.name,
                    decimal(worst.speed())
                )?;
            }
            if suite == Suite::Jillclimb {
                cells.retain(|c| c.current.exceeds(c.reference));
                cells.sort_unstable_by(|a, b| {
                    b.increase()
                        .total_cmp(&a.increase())
                        .then(b.name.cmp(a.name))
                });
                for cell in cells.iter().take(MAX_REGRESSIONS) {
                    writeln!(
                        regressions,
                        "{group}\t{column}\t{}\t{}\t{}\t{}",
                        cell.name,
                        cell.reference,
                        cell.current,
                        decimal(cell.increase())
                    )?;
                }
            }
        }
        Ok(Self {
            medians,
            scores,
            regressions,
        })
    }

    #[must_use]
    pub fn scores(&self) -> &str {
        &self.scores
    }

    #[must_use]
    pub fn tables(&self) -> [(&'static str, &str); 3] {
        [
            ("medians", &self.medians),
            ("scores", &self.scores),
            ("regressions", &self.regressions),
        ]
    }
}

struct Cell {
    name: &'static str,
    reference: Median,
    current: Median,
}

impl Cell {
    fn speed(&self) -> f64 {
        self.reference.over(self.current)
    }

    fn increase(&self) -> f64 {
        self.current.over(self.reference)
    }
}

// Keep odd-count medians integral, even for counts above 2^53.
#[derive(Clone, Copy)]
enum Median {
    Count(u128),
    Average(f64),
}

impl Median {
    fn new(mut samples: Vec<u128>) -> Self {
        samples.sort_unstable();
        let middle = samples.len() / 2;
        if !samples.len().is_multiple_of(2) {
            return Self::Count(samples[middle]);
        }
        let (low, high) = (samples[middle - 1], samples[middle]);
        Self::Average((low as f64).midpoint(high as f64))
    }

    fn value(self) -> f64 {
        match self {
            Self::Count(n) => n as f64,
            Self::Average(n) => n,
        }
    }

    fn exceeds(self, other: Self) -> bool {
        match (self, other) {
            (Self::Count(a), Self::Count(b)) => a > b,
            _ => self.value() > other.value(),
        }
    }

    fn over(self, other: Self) -> f64 {
        self.value() / other.value()
    }
}

impl fmt::Display for Median {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Count(n) => n.fmt(f),
            Self::Average(n) => f.write_str(&decimal(*n)),
        }
    }
}

fn summarize(costs: Costs<Vec<u128>>) -> Costs<Median> {
    costs
        .into_iter()
        .map(|(metric, samples)| (metric, Median::new(samples)))
        .collect()
}

fn append_costs(row: &mut String, suite: Suite, costs: &Costs<Median>) -> fmt::Result {
    for metric in suite.metrics() {
        row.push('\t');
        if let Some(cost) = costs.get(metric) {
            write!(row, "{cost}")?;
        }
    }
    Ok(())
}

fn geometric_mean(ratios: impl ExactSizeIterator<Item = f64>) -> f64 {
    let count = ratios.len();
    (ratios.map(f64::ln).sum::<f64>() / count as f64).exp()
}

/// Print positive costs and ratios with 12 significant digits. The rounded
/// exponent determines when the report switches to scientific notation.
fn decimal(value: f64) -> String {
    let places = (DIGITS - 1) as usize;
    let scientific = format!("{value:.places$e}");
    let (mantissa, exponent) = scientific.split_once('e').expect("finite cost");
    let exponent: i32 = exponent.parse().unwrap();
    if (-4..DIGITS).contains(&exponent) {
        let places = (DIGITS - 1 - exponent) as usize;
        let fixed = format!("{value:.places$}");
        trim_fraction(&fixed).to_owned()
    } else {
        format!("{}e{exponent:+03}", trim_fraction(mantissa))
    }
}

fn trim_fraction(s: &str) -> &str {
    if s.contains('.') {
        s.trim_end_matches('0').trim_end_matches('.')
    } else {
        s
    }
}
