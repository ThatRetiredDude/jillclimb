//! Warm, single-threaded measurements. Fixture loading precedes the timed
//! operation. Each sample retains its output for validation after timing.
#![forbid(unsafe_code)]

use std::env;
use std::sync::atomic::{AtomicUsize, Ordering};

use divan::{Bencher, Divan};
use jillclimb::export_cache;
use jillclimb_benchmark_plan::{PLAN, dry_run};
use jillclimb_benchmark_source::{Code, CompilerHost, Source};

/// Keep the four phase names and their argument sets the same for scripts
/// and modules. Register in the adapter so fully qualified phase filters
/// continue to work.
#[macro_export]
macro_rules! javascript_phases {
    ($case:ty, $args:expr, $sample:path) => {
        $crate::javascript_phases!($case, $args, $sample,
            parse_source => Parse, compile_verify => Compile,
            import_cache_verify => Import, execute => Execute);
    };
    ($case:ty, $args:expr, $sample:path, $($name:ident => $phase:ident),+) => {
        $(#[divan::bench(args = $args)]
        fn $name(bencher: divan::Bencher, case: &$case) {
            $sample($crate::Phase::$phase, bencher, case);
        })+
    };
}

const SAMPLES: u32 = 10;
const EMPTY: &str = "no benchmark samples validated";
static CHECKED: AtomicUsize = AtomicUsize::new(0);

pub enum Phase {
    Parse,
    Compile,
    Import,
    Execute,
}

impl Phase {
    /// Run the selected phase. The embedder supplies a check for the
    /// reference program and measures execution in its own fresh realms.
    ///
    /// # Panics
    /// If a parse, verified image or sample fails validation.
    pub fn bench(
        self,
        bencher: Bencher,
        source: &Source<'_, impl CompilerHost>,
        check_reference: impl FnOnce(&Code),
        execute: impl FnOnce(Bencher, &Code),
    ) {
        let reference = || {
            let program = source.compile().unwrap();
            check_reference(&program);
            program
        };
        match self {
            Self::Parse => {
                let tree = source.parse().unwrap();
                let nodes = tree.nodes().unwrap();
                assert_eq!(
                    nodes.last().expect("missing syntax root").kind,
                    source.root()
                );
                measure(
                    bencher,
                    || (),
                    |()| source.parse(),
                    |(), parsed| {
                        assert!(
                            parsed.unwrap().nodes().unwrap() == nodes,
                            "wrong syntax tree"
                        );
                    },
                );
            }
            Self::Compile => {
                let expected = reference();
                measure(
                    bencher,
                    || (),
                    |()| source.compile(),
                    |(), code| {
                        assert!(
                            source.identical(&code.unwrap(), &expected),
                            "wrong verified bytecode"
                        );
                    },
                );
            }
            Self::Import => {
                let expected = reference();
                measure(
                    bencher,
                    || export_cache(&expected),
                    |reader| source.import(reader),
                    |_, code| {
                        assert!(
                            source.identical(&code.unwrap(), &expected),
                            "wrong verified bytecode"
                        );
                    },
                );
            }
            Self::Execute => execute(bencher, &source.compile().unwrap()),
        }
    }
}

// Divan drops by-reference inputs after stopping the timer. Keep both
// the result and its realm alive until then, even for the final sample.
struct Iteration<'a, I, O> {
    input: I,
    output: Option<O>,
    check: &'a dyn Fn(&mut I, O),
}

impl<I, O> Drop for Iteration<'_, I, O> {
    fn drop(&mut self) {
        if !std::thread::panicking() {
            (self.check)(
                &mut self.input,
                self.output.take().expect("missing benchmark result"),
            );
            CHECKED.fetch_add(1, Ordering::Relaxed);
        }
    }
}

/// # Panics
/// If the run settings are invalid or no samples validate during measurement.
pub fn run() {
    // One iteration per sample bounds deferred-drop memory even with a
    // user-supplied sample size. Sample count and phase filters stay tunable.
    let runner = Divan::default()
        .sample_count(SAMPLES)
        .config_with_args()
        .sample_size(1)
        .threads([1]);
    let listing = options().any(|arg| arg == "--list");
    assert!(!dry_run() || listing, "pass --list for a Divan dry run");
    let sort = divan_sort();
    if let Some(order) = PLAN.order {
        assert!(
            sort == "--sort=location",
            "plan requires --sort=location (got {sort})"
        );
        eprintln!("order={order}");
    } else {
        eprintln!("Divan measures with {sort}");
    }
    if let Some(cases) = PLAN.selection() {
        eprintln!("cases={cases}");
    }
    runner.main();
    assert!(listing || CHECKED.load(Ordering::Relaxed) > 0, "{EMPTY}");
}

/// # Panics
/// If the row has no validated samples.
pub fn measure<I, O>(
    bencher: Bencher,
    setup: impl Fn() -> I,
    operation: impl Fn(&mut I) -> O,
    check: impl Fn(&mut I, O),
) {
    let before = CHECKED.load(Ordering::Relaxed);
    bencher
        .with_inputs(|| Iteration {
            input: setup(),
            output: None,
            check: &check,
        })
        .bench_local_refs(|sample| {
            sample.output = Some(operation(&mut sample.input));
        });
    assert!(CHECKED.load(Ordering::Relaxed) > before, "{EMPTY}");
}

// Only location sort measures cases in the slice order used by terse listings.
// Divan has parsed the options but exposes no getter for the effective sort.
fn divan_sort() -> String {
    let mut sort = match (env::var("DIVAN_SORT"), env::var("DIVAN_SORTR")) {
        (Ok(attr), _) => format!("--sort={attr}"),
        (_, Ok(attr)) => format!("--sortr={attr}"),
        _ => "--sort=kind".to_owned(),
    };
    let mut args = options();
    while let Some(arg) = args.next() {
        if matches!(arg.as_str(), "--sort" | "--sortr") {
            sort = format!("{arg}={}", args.next().unwrap());
        } else if arg.starts_with("--sort=") || arg.starts_with("--sortr=") {
            sort = arg;
        }
    }
    sort
}

fn options() -> impl Iterator<Item = String> {
    env::args().skip(1).take_while(|arg| arg != "--")
}
