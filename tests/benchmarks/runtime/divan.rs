//! Warm, single-threaded jillclimb measurements. Use `BENCH_CASE` to replace
//! the focused cases (or `*` for all), and `--test_arg` to filter by phase.
//! Each row is independent. Only the fixed-count runner produces scores.
#![forbid(unsafe_code)]

use std::collections::BTreeSet;
use std::env;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};

use divan::{Bencher, Divan};
use jillclimb::{Kind, export_cache};
use jillclimb_cases::Case;
use jillclimb_workload::{Code, Embedding, Module, profile_compile, profile_execute, profile_json};

const DEFAULT_CASES: &str = "rows-100,base64-32mib,settled-2";
const SAMPLES: u32 = 10;
const EMPTY: &str = "no benchmark samples validated";
static CHECKED: AtomicUsize = AtomicUsize::new(0);

// Divan drops by-reference inputs after stopping the timer. Keep both
// the result and its realm alive until then, even for the final sample.
struct Iteration<'a, I, O> {
    input: I,
    output: Option<O>,
    check: &'a dyn Fn(&I, O),
}

impl<I, O> Drop for Iteration<'_, I, O> {
    fn drop(&mut self) {
        if !std::thread::panicking() {
            (self.check)(
                &self.input,
                self.output.take().expect("missing benchmark result"),
            );
            CHECKED.fetch_add(1, Ordering::Relaxed);
        }
    }
}

fn main() {
    // One iteration per sample bounds deferred-drop memory even with a
    // user-supplied sample size. Sample count and phase filters stay tunable.
    Divan::default()
        .sample_count(SAMPLES)
        .config_with_args()
        .sample_size(1)
        .threads([1])
        .main();
    assert!(
        CHECKED.load(Ordering::Relaxed) > 0 || env::args().any(|arg| arg == "--list"),
        "{EMPTY}"
    );
}

fn selected(json: bool) -> Vec<&'static Case> {
    let value = env::var_os("BENCH_CASE");
    let selection = value.as_ref().map_or(DEFAULT_CASES, |value| {
        value.to_str().expect("invalid benchmark selection")
    });
    let mut names: BTreeSet<_> = selection.split(',').collect();
    let all = selection == "*";
    let cases = Case::all()
        .filter(|case| (all || names.remove(case.name)) && case.is_json() == json)
        .collect();
    assert!(all || names.is_empty(), "unknown benchmark cases {names:?}");
    cases
}

fn load(case: &Case) -> Vec<u8> {
    let inputs = env::var_os("INPUTS").expect("missing fixture directory");
    case.read(&Path::new(&inputs).join(case.name)).unwrap()
}

fn measure<I, O>(
    bencher: Bencher,
    setup: impl Fn() -> I,
    operation: impl Fn(&mut I) -> O,
    check: impl Fn(&I, O),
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

// Check the reference program against the synthetic trace and output once.
// Each timed compilation or import must reproduce its entire verified image.
fn reference(module: &Module<'_>) -> Code {
    let program = profile_compile(module).unwrap();
    let state = module.embedding.prepare().unwrap();
    let completion = profile_execute(&state, &program).unwrap();
    state.check_module(module, completion).unwrap();
    program
}

#[divan::bench(args = selected(true))]
fn parse_json(bencher: Bencher, case: &Case) {
    let input = load(case);
    let embedding = Embedding::json().unwrap();
    measure(
        bencher,
        || embedding.prepare().unwrap(),
        |state| profile_json(state, &input),
        |state, value| state.check_json(&input, value.unwrap()).unwrap(),
    );
}

// Syntax and early errors only. The public parser returns a detached tree.
#[divan::bench(args = selected(false))]
fn parse_source(bencher: Bencher, case: &Case) {
    let input = load(case);
    let module = Module::new(std::str::from_utf8(&input).unwrap()).unwrap();
    let tree = module.parse().unwrap();
    let nodes = tree.nodes().unwrap();
    assert_eq!(
        nodes.last().expect("missing syntax root").kind,
        Kind::Module
    );
    measure(
        bencher,
        || (),
        |()| module.parse(),
        |(), parsed| {
            assert!(
                parsed.unwrap().nodes().unwrap() == nodes,
                "wrong syntax tree"
            )
        },
    );
}

// Includes parsing, lowering and bytecode verification.
#[divan::bench(args = selected(false))]
fn compile_verify(bencher: Bencher, case: &Case) {
    let input = load(case);
    let module = Module::new(std::str::from_utf8(&input).unwrap()).unwrap();
    let expected = reference(&module);
    measure(
        bencher,
        || (),
        |()| profile_compile(&module),
        |(), result| module.check_code(&result.unwrap(), &expected).unwrap(),
    );
}

// The public cache interface streams typed records. Start a reader over
// resident bytecode in setup. Traversal and verification are timed.
#[divan::bench(args = selected(false))]
fn import_cache_verify(bencher: Bencher, case: &Case) {
    let input = load(case);
    let module = Module::new(std::str::from_utf8(&input).unwrap()).unwrap();
    let expected = reference(&module);
    measure(
        bencher,
        || export_cache(&expected),
        |reader| module.import(reader),
        |_, result| module.check_code(&result.unwrap(), &expected).unwrap(),
    );
}

// Prepare immutable bytecode once. Each iteration runs through job drain
// in a fresh realm. Compilation triggered by the guest stays in this phase.
#[divan::bench(args = selected(false))]
fn execute(bencher: Bencher, case: &Case) {
    let input = load(case);
    let module = Module::new(std::str::from_utf8(&input).unwrap()).unwrap();
    let program = profile_compile(&module).unwrap();
    measure(
        bencher,
        || module.embedding.prepare().unwrap(),
        |state| profile_execute(state, &program),
        |state, completion| state.check_module(&module, completion.unwrap()).unwrap(),
    );
}
