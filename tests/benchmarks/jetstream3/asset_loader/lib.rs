//! Provide pinned files to the async workloads without guest I/O.
#![forbid(unsafe_code)]

use std::fmt::Write;

use jillclimb_benchmarks::Suite;

const PRELOAD: &str = "
globalThis.self = globalThis;
globalThis.console = {
    log() {}, warn() {}, assert(test, message) { if (!test) throw Error(message); }
};
globalThis.performance = { now: Date.now };
globalThis.JetStream = {
    getString(s) { if (typeof s !== 'string') throw Error(); return s },
    getBinary(s) { return Uint8Array.fromHex(s) },
    preload: {
";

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
        suite.run(
            name,
            &files,
            "",
            "const b = new Benchmark(); b.buildStdlib(); b.run(); Object.keys(tests).length === 285",
        );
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
            "
            const counts = [];
            const parse = parserIndexJS.prototype.parse;
            parserIndexJS.prototype.parse = function() {
                const ast = parse.call(this);
                if (ast.type !== 'File' || ast.program.type !== 'Program') throw Error();
                counts.push(ast.program.body.length);
                return ast;
            };
            await b.runIteration(0);"
        }
        // The noEmit fixture combines DOM and Web Worker declarations, omits
        // Node's process and imports immerClass from a table keyed by immerclass.
        // Compiling its 118 files separately with TypeScript 5.9.3 reproduced
        // the bundled 5.9.2 diagnostic count and hash, including positions.
        "typescript-lib" => {
            "
            const stats = TypeScriptCompileTest.compileTest(b.tsConfig, b.fileData);
            const text = stats.diagnostics.join('\\n');
            let hash = 0;
            for (let i = 0; i < text.length; ++i)
                hash = (31 * hash + text.charCodeAt(i)) >>> 0;"
        }
        _ => "await b.runIteration(0);",
    };
    let check = match name {
        "first-inspector-code-load" | "multi-inspector-code-load" => "typeof test0 === 'function'",
        "Babylon" => "counts.join(',') === '2,37,3,5'",
        "typescript-lib" => {
            "stats.resultFilesCount === 0 && stats.diagnostics.length === 54 && hash === 4207165174"
        }
        // These two perform the result check inside runIteration.
        "babylonjs-scene-es6" | "babylonjs-startup-es6" => "true",
        "jsdom-d3-startup" | "web-ssr" | "prismjs-startup-es6" | "mobx-startup" => {
            "(await b.validate(), true)"
        }
        _ => panic!("missing result check for {name}"),
    };
    // The scene loader schedules resource completion on a later turn. Its
    // immediate-callback fallback can fire before it has installed a listener.
    let scheduling = match name {
        "babylonjs-scene-es6" | "babylonjs-startup-es6" | "jsdom-d3-startup" => {
            "globalThis.requestAnimationFrame = globalThis.setTimeout = f => Promise.resolve().then(f);"
        }
        _ => "",
    };
    let suffix = format!(
        ";{scheduling}\n(async function() {{
        const b = new Benchmark({{iterationCount: 1, expectedCacheCommentCount: 21222}});
        await b.init();
        if (b.prepareForNextIteration) await b.prepareForNextIteration();
        {iteration}
        return {check};
    }})()"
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
        prefix.push_str(
            "\nif (ast.program.end !== payload.length) throw Error();\nreturn ast.program.body.length;",
        );
        prefix.push_str(after);
    }
    // The upstream runIteration discards the return value of runTest.
    // Make the same call and inspect its result before reporting success.
    let check = tooling_check(name);
    let suffix = format!(
        ";(async function() {{
            const b = new Benchmark();
            await b.init();
            const result = await b.WTBenchmark.runTest(b.files);
            return {check};
        }})()"
    );
    let note = if name == "source-map-wtb" {
        "source-map 0.5.7 JS consumer"
    } else {
        ""
    };
    suite.run_with_note(name, &files, &prefix, &suffix, note);
}

fn tooling_check(name: &str) -> &'static str {
    match name {
        "acorn-wtb" => "result.join(',') === '18479,73648,12608,7354,3880,5760,17842,117058'",
        "babel-minify-wtb" => {
            "result.length === 1 && result[0].code.length === 8999 && result[0].code.includes('class Controller')"
        }
        "babel-wtb" => {
            "result.length === 1 && result[0].code.length === 21248 && result[0].code.includes('Object.defineProperty(exports,')"
        }
        "babylon-wtb" => "result.join(',') === '1,2,1,20,31,2,2,2,1,699'",
        "chai-wtb" => "result === undefined",
        "prettier-wtb" => "result.map(s => s.length).join(',') === '20341,111471,3840,1382,2930'",
        "postcss-wtb" => {
            "result.map(s => s.length).join(',') === '276678,141662,104758' &&
            result.every(s => s.includes('.phone img {\\n      display: block;\\n  }'))"
        }
        "espree-wtb" | "esprima-next-wtb" => "result.join(',') === '11317,44606,38429,10687'",
        "source-map-wtb" => {
            "result[1] === b.files['lodash-4.17.4.min.js.map'] &&
            result[0].length === result[1].length &&
            JSON.parse(result[0]).mappings === JSON.parse(result[1]).mappings"
        }
        _ => panic!("missing WTB result check for {name}"),
    }
}

// The bundled consumer requires Wasm. The upstream workload itself ships
// the earlier JavaScript implementation inside one of its fixture maps.
fn source_map(suite: &Suite, prefix: &mut String, bundle: &str) {
    prefix.push_str(
        "
        const jsMap = JSON.parse(JetStream.preload['source-map.min-0.5.7.js.map']);
        (0, eval)(jsMap.sourcesContent[jsMap.sources.indexOf('webpack:///source-map.min.js')]);
        globalThis.sourceMap.SourceMapConsumer.initialize = () => {};
    ",
    );
    let original = suite.read(bundle);
    let target = r#"exports.SourceMapConsumer = __webpack_require__(/*! ./lib/source-map-consumer */ "./node_modules/source-map/lib/source-map-consumer.js").SourceMapConsumer;"#;
    let (before, after) = original.split_once(target).unwrap();
    assert!(!after.contains(target));
    prefix.push_str(before);
    prefix.push_str("exports.SourceMapConsumer = globalThis.sourceMap.SourceMapConsumer;");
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
