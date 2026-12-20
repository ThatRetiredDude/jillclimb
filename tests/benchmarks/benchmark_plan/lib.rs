//! Assign cases to shards before reordering. Fixed reports rely on the
//! original inventory ordinals, including filtered rows. Divan distributes
//! only the cases selected for a phase.
//!
//! A `benchmark_plan` target supplies JSON via Bazel's `--run_under`.
//! The plan only orders cases assigned to this process. Guest time and
//! entropy sources stay unchanged.
#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::fmt;
use std::fs::{self, File};
use std::path::Path;
use std::sync::LazyLock;

use serde::Deserialize;
use sha2::{Digest, Sha256};

pub static PLAN: LazyLock<Plan> = LazyLock::new(Plan::load);

#[derive(Clone, Copy, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Order {
    #[default]
    Inventory,
    Reverse,
    Selection,
    Shuffle(u64),
}

impl fmt::Display for Order {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Inventory => f.write_str("inventory"),
            Self::Reverse => f.write_str("reverse"),
            Self::Selection => f.write_str("selection"),
            Self::Shuffle(seed) => write!(f, "shuffle:{seed}"),
        }
    }
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Plan {
    /// Without a plan, Divan can use its own sorting options.
    pub order: Option<Order>,
    cases: Vec<String>,
}

impl Plan {
    fn load() -> Self {
        assert!(
            env::var_os("BENCH_ORDER").is_none(),
            "replace BENCH_ORDER with a benchmark_plan target in --run_under"
        );
        let mut plan: Self = if let Some(path) = env::var_os("JILLCLIMB_BENCH_PLAN") {
            let path = Path::new(&path);
            let bytes =
                fs::read(path).unwrap_or_else(|e| panic!("read plan {}: {e}", path.display()));
            serde_json::from_slice(&bytes)
                .unwrap_or_else(|e| panic!("decode plan {}: {e}", path.display()))
        } else {
            Self::default()
        };
        if let Some(csv) = setting("BENCH_CASE") {
            assert!(
                plan.cases.is_empty(),
                "plan already selects cases, omit BENCH_CASE"
            );
            plan.cases = csv.split(',').map(str::to_owned).collect();
        }
        plan
    }

    pub fn selection(&self) -> Option<String> {
        (!self.cases.is_empty()).then(|| self.cases.join(","))
    }

    pub fn fixed<T>(
        &self,
        cases: impl ExactSizeIterator<Item = T>,
        name: impl Fn(&T) -> &str,
    ) -> Vec<(T, bool)> {
        self.rows(cases, "*", name, |_| true, Layout::Fixed)
    }

    fn rows<T>(
        &self,
        cases: impl ExactSizeIterator<Item = T>,
        defaults: &str,
        name: impl Fn(&T) -> &str,
        in_phase: impl Fn(&T) -> bool,
        layout: Layout,
    ) -> Vec<(T, bool)> {
        assert_ne!(cases.len(), 0, "empty benchmark inventory");
        let shard = Shard::from_env(cases.len());
        let ids: Vec<_> = if self.cases.is_empty() {
            defaults.split(',').collect()
        } else {
            self.cases.iter().map(String::as_str).collect()
        };
        let all = ids == ["*"];
        let mut ranks = BTreeMap::new();
        if !all {
            for (i, id) in ids.into_iter().enumerate() {
                assert!(!id.is_empty(), "empty ID in BENCH_CASE");
                assert!(ranks.insert(id, i).is_none(), "repeated BENCH_CASE {id}");
            }
        }

        let mut seen = BTreeSet::new();
        let mut rows = Vec::new();
        let mut ordinal = 0;
        for case in cases {
            let id = name(&case);
            assert!(seen.insert(id.to_owned()), "duplicate case {id}");
            let selected = (all || ranks.contains_key(id)) && in_phase(&case);
            if selected || matches!(layout, Layout::Fixed) {
                if shard.owns(ordinal) {
                    rows.push((case, selected));
                }
                ordinal += 1;
            }
        }
        for id in ranks.keys() {
            assert!(seen.contains(*id), "unknown benchmark cases: {id}");
        }
        match self.order.unwrap_or_default() {
            Order::Inventory => {}
            Order::Reverse => rows.reverse(),
            Order::Selection => {
                assert!(
                    !self.cases.is_empty() && !all,
                    "selection order requires explicit cases in the plan or BENCH_CASE"
                );
                rows.sort_by_key(|(case, _)| ranks.get(name(case)).copied().unwrap_or(usize::MAX));
            }
            Order::Shuffle(seed) => rows.sort_by_cached_key(|(case, _)| {
                // An ID's rank is independent of the selection and shard count.
                Sha256::new_with_prefix(seed.to_be_bytes())
                    .chain_update(name(case).as_bytes())
                    .finalize()
            }),
        }
        rows
    }
}

enum Layout {
    Fixed,
    Phase,
}

struct Shard {
    index: usize,
    total: usize,
}

impl Shard {
    /// # Panics
    /// If the shard environment is invalid or cannot be acknowledged.
    fn from_env(case_count: usize) -> Self {
        let Some(path) = env::var_os("TEST_SHARD_STATUS_FILE") else {
            return Self { index: 0, total: 1 };
        };
        let index = env::var("TEST_SHARD_INDEX").unwrap().parse().unwrap();
        let total = env::var("TEST_TOTAL_SHARDS").unwrap().parse().unwrap();
        assert!(
            index < total && total <= case_count,
            "invalid shard {index} of {total} for {case_count} cases"
        );
        File::create(path).unwrap();
        Self { index, total }
    }

    fn owns(&self, ordinal: usize) -> bool {
        ordinal % self.total == self.index
    }
}

pub fn selected_phase<T>(
    cases: impl ExactSizeIterator<Item = T>,
    defaults: &str,
    name: impl Fn(&T) -> &str,
    in_phase: impl Fn(&T) -> bool,
) -> Vec<T> {
    PLAN.rows(cases, defaults, name, in_phase, Layout::Phase)
        .into_iter()
        .map(|(case, _)| case)
        .collect()
}

/// # Panics
/// If the setting isn't 0 or 1.
pub fn dry_run() -> bool {
    match setting("BENCH_DRY_RUN").as_deref() {
        None | Some("0") => false,
        Some("1") => true,
        _ => panic!("expected BENCH_DRY_RUN=0 or 1"),
    }
}

fn setting(key: &str) -> Option<String> {
    env::var_os(key).map(|s| {
        s.into_string()
            .unwrap_or_else(|_| panic!("invalid UTF-8 in {key}"))
    })
}
