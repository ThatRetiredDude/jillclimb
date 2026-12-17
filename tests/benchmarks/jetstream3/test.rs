//! Run self-checking JavaScript workloads from the `JetStream` 3.0 default inventory.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_benchmarks::Suite;

// JetStreamDriver.js groups 12 SunSpider cases under one of its 77 defaults.
// Of the 88 individual workloads, wasm/test.rs covers 12 and only bomb-workers
// and segmentation need browser workers. The remaining cases run here.
const CASES: &str = include_str!("cases.tsv");
const TIMER: &str = "const performance = { now: Date.now };";

/// Every default single-agent JavaScript workload must run and validate.
#[test]
fn jetstream3() {
    let mut suite = Suite::new("jetstream3", 74);
    suite.add_manifest(std::env::var_os("ASSETS").unwrap());
    // The shell driver supplies this exact generator to deterministic workloads.
    let driver = suite.read("JetStreamDriver.js");
    let (_, method) = driver.split_once("addDeterministicRandom() {").unwrap();
    let random = method.split('`').nth(1).unwrap();
    let strict_random = format!("'use strict';\n{random}");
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
            ("plain", "validatorjs") => "const console = { assert(ok) { if (!ok) throw 1; } };",
            ("plain", _) => "",
            _ => panic!("unknown mode {mode}"),
        };
        let files: Vec<_> = payload.split_whitespace().collect();
        let suffix = iteration(name, mode == "seeded");
        if name == "bigint-noble-ed25519" {
            // Retain Browserify's module handle to check the signing workload.
            let (sham, bundle) = files.split_first().unwrap();
            let prefix = format!(
                "{prefix}\nconst self = globalThis;\n{}\nconst nobleModules = ",
                suite.read(sham)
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
        "Math.random.__resetSeed();"
    } else {
        ""
    };
    match name {
        "splay" => format!("{reset} new Benchmark().runIteration(); SplayTearDown(); true"),
        // Upstream XORs eight identical UTC hashes, masking errors in each run.
        "date-format-tofte-SP" | "date-format-xparb-SP" => {
            let hash = if name == "date-format-tofte-SP" { 319_437_896 } else { 895_433_800 };
            format!("
                const original = run;
                run = function () {{
                    const value = original();
                    if (value !== {hash}) throw 1;
                    return value;
                }};
                const b = new Benchmark();
                b.runIteration();
                b.validate();
                true;")
        }
        "json-parse-inspector" => "
            const b = new Benchmark();
            b.runIteration();
            b.result.length === 846 &&
            b.result[0].method === 'Inspector.enable' &&
            b.result[400].method === 'DOM.childNodeInserted' &&
            b.result[845].id === 68;
        "
        .to_owned(),
        "json-stringify-inspector" => r#"
            const b = new Benchmark();
            b.runIteration();
            b.result.length === 7333850 &&
            b.result.startsWith('[{"id":1,"method":"Inspector.enable"}') &&
            b.result.endsWith('{"result":{},"id":68}]');
        "#
        .to_owned(),
        "doxbee-async" | "doxbee-promise" => "new Benchmark().runIteration(0).then(
            results => {
                if (results.length !== 10000) return false;
                for (let i = 0; i < results.length; i++) {
                    if (!(i in results) || results[i] !== undefined) return false;
                }
                return true;
            }
        )"
        .to_owned(),
        "Box2D" => format!("{reset}
            const make = MakeNewWorld;
            MakeNewWorld = function () {{ world = make(); return world; }};
            new Benchmark().runIteration(0);
            const y = world.GetBodyList().GetPosition().y;
            world.GetBodyCount() === 52 && y > 8.75 && y < 9.75;"),
        // Breadth-first search on this four-neighbour grid gives distance 446.
        "ai-astar" => "
            const b = new Benchmark();
            b.runIteration(0);
            let node = b.graph.grid[123][321];
            for (let g = 446; g > 0; --g) {
                const parent = node.parent;
                if (node.g !== g || node.isWall() ||
                    Math.abs(node.x - parent.x) + Math.abs(node.y - parent.y) !== 1) throw 1;
                node = parent;
            }
            node === b.graph.grid[0][0];".to_owned(),
        // Scalar per-channel convolution with binary32 coefficients and scratch.
        "gaussian-blur" => "
            const b = new Benchmark();
            b.runIteration(0);
            b.buffer[0] === 0x088b985b && b.buffer[98721] === 0x067d7e7d &&
            b.buffer[359999] === 0x047a759f;".to_owned(),
        "proxy-mobx" | "proxy-vue" => "
            const runTest = test;
            let reminders;
            test = function (store, render) {
                reminders = store;
                return runTest(store, render);
            };
            new Benchmark().runIteration(0).then(() =>
                reminders.remindersCount > 0 && reminders.remindersCount < 100 &&
                reminders.completedRemidersCount === 0 && reminders.allTimeCompletedTags.size > 0
            );".to_owned(),
        "threejs" => format!("{reset}
            initialize();
            const sample = particles[0];
            const x = sample.position.x + sample.velocity.x;
            const y = sample.position.y + sample.velocity.y;
            new Benchmark().runIteration(0);
            particles.length === 8000 && sample.position.x === x &&
            sample.position.y === y && renderer.info.render.calls > 0;"),
        // Python's cryptography Ed25519 implementation signed the same 32-byte
        // message with the fixture's fixed key to produce the reference below.
        "bigint-noble-ed25519" => format!("{reset}
            const ed = nobleModules(1);
            const sign = ed.sign;
            let checks = 0;
            ed.sign = async function (message, key) {{
                const signature = await sign(message, key);
                if (ed.utils.bytesToHex(signature) !==
                    'fdb61073aa81f7bebe0b0a799b4bebd31c0cd9f1019628a481cb082dd280a55a9b28fe09dd532d59243b98b761304e6d87779874089d721ef4065622c796c001') throw 1;
                ++checks;
                return signature;
            }};
            new Benchmark().runIteration(0).then(() => checks === 20);"),
        "async-fs" => format!(
            "(async function() {{
            const b = new Benchmark({{iterationCount: 1}});
            await b.prepareForNextIteration();
            {reset}
            await b.runIteration(0);
            await b.validate(1);
            return true;
        }})()"
        ),
        _ => {
            // The fluid solver only checks its answer on frame 15.
            let iterations = if name == "navier-stokes" { 15 } else { 1 };
            format!("{{
                const b = new Benchmark({{iterationCount: {iterations}}});
                for (let i = 0; i < {iterations}; i++) {{
                    if (b.prepareForNextIteration && b.prepareForNextIteration() !== undefined) throw 1;
                    {reset}
                    if (b.runIteration(i) !== undefined) throw 1;
                }}
                if (b.validate && b.validate({iterations}) !== undefined) throw 1;
                true;
            }}")
        }
    }
}
