//! Admit an invocation only when every action and assigned case is accounted for.
#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, anyhow, bail, ensure};
use jillclimb_cases::Case;
use jillclimb_events::Mode;

const METRICS: [&str; 9] = [
    "suite",
    "case",
    "status",
    "source_bytes",
    "compile_ns",
    "execute_ns",
    "fuel",
    "live_bytes",
    "detail",
];
const LIMITS: [&str; 9] = [
    "case",
    "parse_work",
    "compile_work",
    "verify_work",
    "fuel",
    "memory_bytes",
    "frames",
    "modules",
    "jobs",
];

/// The selected layout and validated samples from one suite invocation.
pub struct Invocation {
    pub repeats: usize,
    pub profile: Option<Mode>,
    pub cases: BTreeMap<&'static str, Costs<Vec<u128>>>,
}

impl Invocation {
    /// Read one invocation from the suite's Bazel test log directory.
    ///
    /// # Errors
    /// Rejects missing actions, inconsistent selections, guest quotas,
    /// failed cases and incomplete or mixed measurements.
    pub fn read(root: &Path, suite: Suite, expected: Option<Layout>) -> Result<Self> {
        let Actions { layout, outputs } = Actions::find(root, expected)?;
        ensure!(layout.shards <= Case::all().len(), "more shards than cases");
        let mut settings_seen = None;
        let mut tag = SuiteTag {
            suite,
            expected: None,
        };
        let mut samples: BTreeMap<_, Costs<Vec<_>>> = BTreeMap::new();
        for ((shard, _), path) in outputs {
            let assigned = Case::all().skip(shard - 1).step_by(layout.shards);
            let action = Action::read(&path, &mut tag, assigned)
                .with_context(|| path.display().to_string())?;
            let settings = (action.profile, action.selected);
            if let Some(first) = &settings_seen {
                ensure!(
                    first == &settings,
                    "inconsistent case selection or profiling mode in {}",
                    path.display()
                );
            } else {
                settings_seen = Some(settings);
            }
            for (name, costs) in action.cases {
                let case = samples.entry(name).or_default();
                for (metric, cost) in costs {
                    case.entry(metric).or_default().push(cost);
                }
            }
        }
        let (profile, selected) = settings_seen.context("missing actions")?;
        ensure!(samples.keys().eq(&selected), "incomplete results");
        for (name, costs) in &samples {
            ensure!(
                costs.values().all(|values| values.len() == layout.runs),
                "missing repeat for {name}"
            );
        }
        Ok(Self {
            repeats: layout.runs,
            profile,
            cases: samples,
        })
    }
}

pub type Costs<T> = BTreeMap<Metric, T>;

#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd)]
pub enum Metric {
    Cold,
    Compile,
    Execute,
    Fuel,
    Live,
}

impl Metric {
    const PHASE_COUNT: usize = 3;
    const ALL: [Self; 5] = [
        Self::Compile,
        Self::Execute,
        Self::Cold,
        Self::Fuel,
        Self::Live,
    ];

    #[must_use]
    pub fn phases() -> &'static [Self] {
        &Self::ALL[..Self::PHASE_COUNT]
    }

    fn name(self) -> &'static str {
        match self {
            Self::Cold => "cold",
            Self::Compile => "compile",
            Self::Execute => "execute",
            Self::Fuel => "fuel",
            Self::Live => "live_bytes",
        }
    }

    #[must_use]
    pub fn column(self, unit: &str) -> String {
        let name = self.name();
        if Self::phases().contains(&self) {
            format!("{name}_{unit}")
        } else {
            name.to_owned()
        }
    }
}

#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd)]
pub enum Suite {
    Jillclimb,
    V8,
}

impl Suite {
    #[must_use]
    pub fn reference(self) -> &'static str {
        match self {
            Self::Jillclimb => "baseline",
            Self::V8 => "v8",
        }
    }

    #[must_use]
    pub fn metrics(self) -> &'static [Metric] {
        match self {
            Self::Jillclimb => &Metric::ALL,
            Self::V8 => Metric::phases(),
        }
    }
}

/// The first TSV row sets the suite name for all samples in one invocation.
struct SuiteTag {
    suite: Suite,
    expected: Option<&'static str>,
}

impl SuiteTag {
    fn check(&mut self, tag: &str, case: &str) -> Result<()> {
        let expected = *self.expected.get_or_insert_with(|| {
            let (current, old) = match self.suite {
                Suite::Jillclimb => ("code_mode", "runtime"),
                Suite::V8 => ("code_mode-v8-no-lazy", "runtime-v8-no-lazy"),
            };
            if tag == old { old } else { current }
        });
        ensure!(
            tag == expected,
            "expected suite {expected}, got {tag} for {case}"
        );
        Ok(())
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub struct Layout {
    pub shards: usize,
    pub runs: usize,
}

struct Actions {
    layout: Layout,
    outputs: BTreeMap<(usize, usize), PathBuf>,
}

impl Actions {
    fn find(root: &Path, expected: Option<Layout>) -> Result<Self> {
        let mut layout = None;
        let mut outputs = BTreeMap::new();
        for entry in fs::read_dir(root).with_context(|| root.display().to_string())? {
            let entry = entry?;
            let name = entry.file_name();
            let name = name.to_string_lossy();
            let mut path = entry.path();
            let (mut shard, mut shards, mut run, mut runs) = (1, 1, 1, 1);
            if name.starts_with("shard_") || name.starts_with("run_") {
                let invalid = || format!("invalid run directory {}", path.display());
                let mut rest = name.as_ref();
                if let Some(s) = rest.strip_prefix("shard_") {
                    (shard, shards, rest) = index(s).with_context(invalid)?;
                    rest = rest.strip_prefix('_').unwrap_or(rest);
                }
                if let Some(s) = rest.strip_prefix("run_") {
                    (run, runs, rest) = index(s).with_context(invalid)?;
                }
                ensure!(rest.is_empty(), "{}", invalid());
                path.push("test.outputs");
            } else if name != "test.outputs" {
                continue;
            }
            let dimensions = Layout { shards, runs };
            if expected.is_some_and(|wanted| wanted != dimensions) {
                continue;
            }
            ensure!(
                layout.is_none_or(|seen| seen == dimensions),
                "mixed invocations in {}",
                root.display()
            );
            ensure!(
                (1..=shards).contains(&shard) && (1..=runs).contains(&run),
                "invalid action {name}"
            );
            ensure!(
                outputs.insert((shard, run), path).is_none(),
                "duplicate action {name}"
            );
            layout = Some(dimensions);
        }
        let layout = layout.with_context(|| format!("missing invocation in {}", root.display()))?;
        ensure!(
            layout.shards.checked_mul(layout.runs) == Some(outputs.len()),
            "missing shards or repeats in {}",
            root.display()
        );
        Ok(Self { layout, outputs })
    }
}

struct Action {
    selected: BTreeSet<&'static str>,
    profile: Option<Mode>,
    cases: BTreeMap<&'static str, Costs<u128>>,
}

impl Action {
    fn read(
        out: &Path,
        tag: &mut SuiteTag,
        assigned: impl Iterator<Item = &'static Case>,
    ) -> Result<Self> {
        // The worker writes this marker only after every selected case passes.
        let marker = fs::read_to_string(out.join("selection.txt"))
            .context("missing or invalid selection marker")?;
        let filter = marker.trim_ascii();
        let mut selected: BTreeSet<_> = Case::all().map(|c| c.name).collect();
        if filter != "*" {
            let mut requested: BTreeSet<_> = filter.split(',').collect();
            selected.retain(|&name| requested.remove(name));
            if !requested.is_empty() {
                bail!("unknown selected cases {requested:?}");
            }
        }
        let dump = match fs::read_to_string(out.join("callgrind.tsv")) {
            Ok(text) => Some(text),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(e).context("cannot read callgrind.tsv"),
        };
        let mut profiles = Profiles::parse(dump.as_deref(), tag)?;

        let mut remaining: BTreeMap<_, _> = assigned.map(|c| (c.name, c)).collect();
        let mut cases = BTreeMap::new();
        let mut need_limits = BTreeSet::new();
        let metrics =
            fs::read_to_string(out.join("metrics.tsv")).context("cannot read metrics.tsv")?;
        for row in rows(&metrics, METRICS)? {
            let [engine, name, status, measurements @ ..] = row?;
            tag.check(engine, name)?;
            let case = remaining
                .remove(name)
                .with_context(|| format!("wrong shard or duplicate case {name}"))?;
            if !selected.contains(name) {
                ensure!(
                    status == "FILTERED" && measurements.into_iter().all(str::is_empty),
                    "invalid filtered row for {name}"
                );
                continue;
            }
            let [size, compile, execute, fuel, live, detail] = measurements;
            ensure!(
                status == "PASS"
                    && size == case.source_bytes.to_string()
                    && detail == case.detail(),
                "failed or changed case {name}"
            );
            let mut cost = Costs::new();
            let execution = profiles.cost(case.name, Metric::Execute, execute)?;
            cost.insert(Metric::Execute, execution);
            if case.is_json() {
                ensure!(compile.is_empty(), "unexpected compile time for {name}");
            } else {
                let compilation = profiles.cost(case.name, Metric::Compile, compile)?;
                cost.insert(Metric::Compile, compilation);
                // Cold cost must pair the phases from the same sample.
                let cold = compilation
                    .checked_add(execution)
                    .context("cold cost overflow")?;
                cost.insert(Metric::Cold, cold);
            }
            match tag.suite {
                Suite::Jillclimb => {
                    cost.insert(Metric::Fuel, positive(fuel)?);
                    cost.insert(Metric::Live, positive(live)?);
                    need_limits.insert(name);
                }
                Suite::V8 => ensure!(
                    fuel.is_empty() && live.is_empty(),
                    "unexpected oracle counters for {name}"
                ),
            }
            cases.insert(case.name, cost);
        }
        ensure!(remaining.is_empty(), "incomplete inventory");
        ensure!(profiles.counts.is_empty(), "extra profile");
        let limits =
            fs::read_to_string(out.join("limits.tsv")).context("cannot read limits.tsv")?;
        for row in rows(&limits, LIMITS)? {
            let [name, quotas @ ..] = row?;
            ensure!(
                need_limits.remove(name),
                "unexpected or duplicate limits for {name}"
            );
            ensure!(
                quotas.iter().all(|&q| q == "unlimited"),
                "unexpected guest quota for {name}"
            );
        }
        ensure!(need_limits.is_empty(), "incomplete limits");
        Ok(Self {
            selected,
            profile: profiles.mode,
            cases,
        })
    }
}

#[derive(Default)]
struct Profiles<'a> {
    mode: Option<Mode>,
    counts: BTreeMap<(&'a str, &'a str), u128>,
}

impl<'a> Profiles<'a> {
    fn parse(dump: Option<&'a str>, tag: &mut SuiteTag) -> Result<Self> {
        let Some(dump) = dump else {
            return Ok(Self::default());
        };
        ensure!(tag.suite == Suite::Jillclimb, "unexpected oracle profile");
        let mut lines = dump.lines();
        let events = lines
            .next()
            .and_then(|h| h.strip_prefix("suite\tcase\tphase\t"))
            .context("invalid Callgrind header")?;
        let mode = [Mode::Instructions, Mode::Bus, Mode::Simulate]
            .into_iter()
            .find(|m| events.split('\t').eq(m.events().iter().copied()))
            .context("invalid Callgrind events")?;
        let mut counts = BTreeMap::new();
        for line in lines {
            let fields: Vec<_> = line.split('\t').collect();
            let &[engine, name, phase, ir, ref extra @ ..] = fields.as_slice() else {
                bail!("incomplete Callgrind row");
            };
            tag.check(engine, name)?;
            ensure!(
                1 + extra.len() == mode.events().len(),
                "invalid profile for {name}"
            );
            for n in extra {
                natural(n)?;
            }
            ensure!(
                counts.insert((name, phase), positive(ir)?).is_none(),
                "duplicate {phase} profile for {name}"
            );
        }
        Ok(Self {
            mode: Some(mode),
            counts,
        })
    }

    fn cost(&mut self, name: &'a str, metric: Metric, ns: &str) -> Result<u128> {
        let phase = metric.name();
        if self.mode.is_none() {
            return positive(ns).with_context(|| format!("{name} {phase} time"));
        }
        ensure!(ns.is_empty(), "unexpected timing in profile for {name}");
        self.counts
            .remove(&(name, phase))
            .with_context(|| format!("missing {phase} profile for {name}"))
    }
}

fn natural(text: &str) -> Result<u128> {
    let invalid = || format!("invalid measurement {text:?}");
    ensure!(text.bytes().all(|b| b.is_ascii_digit()), "{}", invalid());
    text.parse().with_context(invalid)
}

fn positive(text: &str) -> Result<u128> {
    let value = natural(text)?;
    ensure!(value > 0, "zero measurement");
    Ok(value)
}

fn index(text: &str) -> Option<(usize, usize, &str)> {
    let (i, rest) = text.split_once("_of_")?;
    if !i.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let (n, suffix) = rest.split_at(rest.bytes().take_while(u8::is_ascii_digit).count());
    Some((i.parse().ok()?, n.parse().ok()?, suffix))
}

fn rows<'a, const N: usize>(
    text: &'a str,
    header: [&str; N],
) -> Result<impl Iterator<Item = Result<[&'a str; N]>>> {
    let mut lines = text.lines();
    ensure!(
        lines.next().is_some_and(|h| h.split('\t').eq(header)),
        "expected columns {header:?}"
    );
    Ok(lines.map(|line| {
        line.split('\t')
            .collect::<Vec<_>>()
            .try_into()
            .map_err(|_| anyhow!("expected {N} fields in {line:?}"))
    }))
}
