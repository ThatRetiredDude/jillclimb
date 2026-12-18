//! Provide pinned files to the async workloads without guest I/O.
#![forbid(unsafe_code)]

use std::fmt::Write;

use jillclimb_benchmarks::Suite;

const PRELOAD: &str = include_str!("lib_cases/preload.raw.js");

/// Supply the pinned operands and run the upstream entry point and checks.
///
/// # Panics
/// The pinned workload inventory or file list is invalid.
pub fn run(suite: &mut Suite, name: &str, payload: &str) {
    if !suite.is_selected(name) {
        suite.run(name, &[], "", "");
        return;
    }
    if name == "WSL" {
        let driver = suite.read(payload);
        let files: Vec<_> = driver
            .lines()
            .filter_map(|line| line.trim().strip_prefix("\"./")?.strip_suffix("\","))
            .filter(|path| path.starts_with("WSL/"))
            .collect();
        assert_eq!(files.len(), 148);
        suite.run(name, &files, "", include_str!("lib_cases/wpt.js"));
        return;
    }
    let mut files = Vec::new();
    let mut prefix = PRELOAD.to_owned();
    for field in payload.split_whitespace() {
        if let Some((key, path)) = field.split_once('=') {
            preload(suite, &mut prefix, key, path);
        } else {
            files.push(field);
        }
    }
    if name.ends_with("-wtb") {
        run_tooling(suite, name, files, prefix);
        return;
    }
    prefix.push_str("}};\n");
    let iteration = match name {
        "Babylon" => {
            include_str!("lib_cases/counts.js")
        }
        // The noEmit fixture combines DOM and Web Worker declarations, omits
        // Node's process and imports immerClass from a table keyed by immerclass.
        // Compiling its 118 files separately with TypeScript 5.9.3 reproduced
        // the bundled 5.9.2 diagnostic count and hash, including positions.
        "typescript-lib" => {
            include_str!("lib_cases/stats.js")
        }
        _ => include_str!("lib_cases/iteration.js"),
    };
    let check = match name {
        "first-inspector-code-load" | "multi-inspector-code-load" => {
            include_str!("lib_cases/test0.js")
        }
        "Babylon" => include_str!("lib_cases/check_counts.js"),
        "typescript-lib" => {
            include_str!("lib_cases/check_stats.js")
        }
        // These two perform the result check inside runIteration.
        "babylonjs-scene-es6" | "babylonjs-startup-es6" => include_str!("lib_cases/complete.js"),
        "jsdom-d3-startup" | "web-ssr" | "prismjs-startup-es6" | "mobx-startup" => {
            include_str!("lib_cases/validate.js")
        }
        _ => panic!("missing result check for {name}"),
    };
    // The scene loader schedules resource completion on a later turn. Its
    // immediate-callback fallback can fire before it has installed a listener.
    let scheduling = match name {
        "babylonjs-scene-es6" | "babylonjs-startup-es6" | "jsdom-d3-startup" => {
            include_str!("lib_cases/scheduling.js")
        }
        _ => "",
    };
    let suffix = format!(
        include_str!("lib_cases/scheduled.js.in"),
        scheduling = scheduling,
        iteration = iteration,
        check = check
    );
    suite.run(name, &files, &prefix, &suffix);
}

fn run_tooling(suite: &mut Suite, name: &str, mut files: Vec<&str>, mut prefix: String) {
    let driver = suite.read("JetStreamDriver.js");
    let (_, rest) = driver.split_once("const WPT_FILE_NAMES = {\n").unwrap();
    let (assets, _) = rest.split_once("};").unwrap();
    for row in assets.lines() {
        let row = row
            .trim()
            .strip_prefix('"')
            .unwrap()
            .strip_suffix("\",")
            .unwrap();
        let (key, path) = row.split_once("\": \"").unwrap();
        if key.ends_with(".wasm") {
            continue;
        }
        preload(
            suite,
            &mut prefix,
            key,
            &format!("web-tooling-benchmark/third_party/{path}"),
        );
    }
    prefix.push_str("}};\n");
    if name == "source-map-wtb" {
        source_map(suite, &mut prefix, files.remove(0));
    } else if name == "babylon-wtb" {
        // Preserve the parser's results, which this bundle discards.
        let parse = "babylon__WEBPACK_IMPORTED_MODULE_0__.parse(payload, options);";
        let bundle = suite.read(files.remove(0));
        let (before, after) = bundle.split_once(parse).unwrap();
        assert!(!after.contains(parse));
        prefix.push_str(before);
        prefix.push_str("const ast = ");
        prefix.push_str(parse);
        prefix.push_str(include_str!("lib_cases/ast_body.raw.js"));
        prefix.push_str(after);
    }
    // The upstream runIteration discards the return value of runTest.
    // Make the same call and inspect its result before reporting success.
    let check = tooling_check(name);
    let suffix = format!(include_str!("lib_cases/wtb.js.in"), check = check);
    let note = if name == "source-map-wtb" {
        "source-map 0.5.7 JS consumer"
    } else {
        ""
    };
    suite.run_with_note(name, &files, &prefix, &suffix, note);
}

fn tooling_check(name: &str) -> &'static str {
    match name {
        "acorn-wtb" => include_str!("lib_cases/tooling_check.js"),
        "babel-minify-wtb" => {
            include_str!("lib_cases/tooling_check_2.js")
        }
        "babel-wtb" => {
            include_str!("lib_cases/tooling_check_3.js")
        }
        "babylon-wtb" => include_str!("lib_cases/tooling_check_4.js"),
        "chai-wtb" => include_str!("lib_cases/tooling_check_5.js"),
        "prettier-wtb" => include_str!("lib_cases/tooling_check_6.js"),
        "postcss-wtb" => {
            include_str!("lib_cases/tooling_check_7.js")
        }
        "espree-wtb" | "esprima-next-wtb" => include_str!("lib_cases/tooling_check_8.js"),
        "source-map-wtb" => {
            include_str!("lib_cases/tooling_check_9.js")
        }
        _ => panic!("missing WTB result check for {name}"),
    }
}

// The bundled consumer requires Wasm. The upstream workload itself ships
// the earlier JavaScript implementation inside one of its fixture maps.
fn source_map(suite: &Suite, prefix: &mut String, bundle: &str) {
    prefix.push_str(include_str!("lib_cases/source_map.js"));
    let original = suite.read(bundle);
    let target = r#"exports.SourceMapConsumer = __webpack_require__(/*! ./lib/source-map-consumer */ "./node_modules/source-map/lib/source-map-consumer.js").SourceMapConsumer;"#;
    let (before, after) = original.split_once(target).unwrap();
    assert!(!after.contains(target));
    prefix.push_str(before);
    prefix.push_str(include_str!("lib_cases/source_map_consumer.js"));
    prefix.push_str(after);
}

fn preload(suite: &Suite, prefix: &mut String, key: &str, path: &str) {
    write!(prefix, "{key:?}:\"").unwrap();
    if path.ends_with(".glb") {
        for b in suite.read_bytes(path) {
            write!(prefix, "{b:02x}").unwrap();
        }
    } else {
        for c in suite.read(path).chars() {
            match c {
                '"' | '\\' => {
                    prefix.push('\\');
                    prefix.push(c);
                }
                '\n' => prefix.push_str("\\n"),
                '\r' => prefix.push_str("\\r"),
                _ => prefix.push(c),
            }
        }
    }
    prefix.push_str("\",\n");
}
