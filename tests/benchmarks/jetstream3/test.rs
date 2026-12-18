//! Run self-checking JavaScript workloads from the `JetStream` 3.0 default inventory.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_benchmarks::Suite;

// JetStreamDriver.js groups 12 SunSpider cases under one of its 77 defaults.
// Of the 88 individual workloads, wasm/test.rs covers 12 and only bomb-workers
// and segmentation need browser workers. The remaining cases run here.
const CASES: &str = include_str!("cases.tsv");
const TIMER: &str = include_str!("cases/timer.js");

/// Every default single-agent JavaScript workload must run and validate.
#[test]
fn jetstream3() {
    let mut suite = Suite::new("jetstream3", 74);
    suite.add_manifest(std::env::var_os("ASSETS").unwrap());
    // The shell driver supplies this exact generator to deterministic workloads.
    let driver = suite.read("JetStreamDriver.js");
    let (_, method) = driver.split_once("addDeterministicRandom() {").unwrap();
    let random = method.split('`').nth(1).unwrap();
    let strict_random = format!(include_str!("cases/seed.js.in"), random = random);
    let timed_random = format!("{random}\n{TIMER}");
    for row in CASES.lines() {
        let (name, rest) = row.split_once('\t').unwrap();
        let (mode, payload) = rest.split_once('\t').unwrap();
        if mode == "asset" {
            jillclimb_asset_loader::run(&mut suite, name, payload);
            continue;
        }
        let prefix = match (mode, name) {
            ("seeded", "async-fs" | "sync-fs" | "UniPoker") => &strict_random,
            ("seeded", "splay" | "mandreel") => &timed_random,
            ("seeded", _) => random,
            ("plain", "cdjs") => TIMER,
            ("plain", "validatorjs") => include_str!("cases/console.js"),
            ("plain", _) => "",
            _ => panic!("unknown mode {mode}"),
        };
        let files: Vec<_> = payload.split_whitespace().collect();
        let suffix = iteration(name, mode == "seeded");
        if name == "bigint-noble-ed25519" {
            // Retain Browserify's module handle to check the signing workload.
            let (sham, bundle) = files.split_first().unwrap();
            let prefix = format!(
                include_str!("cases/noble_modules.js.in"),
                suite.read(sham),
                prefix = prefix
            );
            suite.run(name, bundle, &prefix, &suffix);
        } else {
            suite.run(name, &files, prefix, &suffix);
        }
    }
    suite.finish();
}

fn iteration(name: &str, seeded: bool) -> String {
    let reset = if seeded {
        include_str!("cases/reset.js")
    } else {
        ""
    };
    match name {
        "splay" => format!(include_str!("cases/splay.js.in"), reset = reset),
        // Upstream XORs eight identical UTC hashes, masking errors in each run.
        "date-format-tofte-SP" | "date-format-xparb-SP" => {
            let hash = if name == "date-format-tofte-SP" {
                319_437_896
            } else {
                895_433_800
            };
            format!(include_str!("cases/date_format.js.in"), hash = hash)
        }
        "json-parse-inspector" => include_str!("cases/parse.js").to_owned(),
        "json-stringify-inspector" => include_str!("cases/stringify.js").to_owned(),
        "doxbee-async" | "doxbee-promise" => include_str!("cases/doxbee.js").to_owned(),
        "Box2D" => format!(include_str!("cases/box2d.js.in"), reset = reset),
        // Breadth-first search on this four-neighbour grid gives distance 446.
        "ai-astar" => include_str!("cases/astar.js").to_owned(),
        // Scalar per-channel convolution with binary32 coefficients and scratch.
        "gaussian-blur" => include_str!("cases/blur.js").to_owned(),
        "proxy-mobx" | "proxy-vue" => include_str!("cases/proxy.js").to_owned(),
        "threejs" => format!(include_str!("cases/threejs.js.in"), reset = reset),
        // Python's cryptography Ed25519 implementation signed the same 32-byte
        // message with the fixture's fixed key to produce the reference below.
        "bigint-noble-ed25519" => format!(include_str!("cases/ed25519.js.in"), reset = reset),
        "async-fs" => format!(include_str!("cases/async_benchmark.js.in"), reset = reset),
        _ => {
            // The fluid solver only checks its answer on frame 15.
            let iterations = if name == "navier-stokes" { 15 } else { 1 };
            format!(
                include_str!("cases/benchmark.js.in"),
                iterations = iterations,
                reset = reset
            )
        }
    }
}
