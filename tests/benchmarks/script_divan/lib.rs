//! Use the fixed suite's inputs, job drain and completion checks for each warm sample.
#![forbid(unsafe_code)]

use std::future::poll_fn;
use std::pin::Pin;
use std::sync::LazyLock;
use std::task::{Context, Poll, Waker};

use divan::Bencher;
use jillclimb::Policy;
use jillclimb_benchmark_corpus::{Corpus, Entry};
use jillclimb_benchmark_plan::selected_phase;
use jillclimb_benchmarks::Arena;
use jillclimb_checked_divan::{self as harness, Phase, javascript_phases, measure};

static CORPUS: LazyLock<Corpus> = LazyLock::new(Corpus::open);

javascript_phases!(Entry, selected(), sample);

pub fn run_suite() {
    harness::run();
}

fn selected() -> Vec<&'static Entry> {
    selected_phase(CORPUS.cases.iter(), &CORPUS.defaults, |c| &c.name, |_| true)
}

fn sample(phase: Phase, bencher: Bencher, case: &Entry) {
    let script = case.load();
    let arena = Arena::default();
    let policy = Policy::permissive();
    let host = arena.host(&script.assets, &policy);
    phase.bench(
        bencher,
        &host.source(&script.source),
        |program| {
            // Run in a separate host so even a large compiled Wasm module
            // is released before compiler or cache timing starts.
            let arena = Arena::default();
            let host = arena.host(&script.assets, &policy);
            host.execute(program).unwrap().check().unwrap();
        },
        |bencher, program| {
            measure_execution(bencher, || async {
                let arena = Arena::default();
                let host = arena.host(&script.assets, &policy);
                boundary().await;
                let outcome = host.execute(program);
                boundary().await;
                outcome.unwrap().check().unwrap();
            })
        },
    );
}

// The completed realm borrows its host, which borrows the Wasm arena. A
// pinned future lets these borrows span timer boundaries without leaking
// or reusing any of the three. Only the middle poll is timed.
fn measure_execution<F>(bencher: Bencher, setup: impl Fn() -> F)
where
    F: Future<Output = ()>,
{
    let poll = |sample: &mut Pin<Box<F>>| {
        sample
            .as_mut()
            .poll(&mut Context::from_waker(Waker::noop()))
    };
    measure(
        bencher,
        || {
            let mut sample = Box::pin(setup());
            assert!(poll(&mut sample).is_pending());
            sample
        },
        poll,
        |sample, execution| {
            assert!(execution.is_pending());
            assert!(poll(sample).is_ready());
        },
    );
}

fn boundary() -> impl Future<Output = ()> {
    let mut next = Poll::Pending;
    poll_fn(move |_| std::mem::replace(&mut next, Poll::Ready(())))
}
