//! Replay only reported misses, using Bazel's pinned inputs, not the report text.
#![cfg(test)]
#![forbid(unsafe_code)]

use std::env;
use std::fs;
use std::path::{Component, Path, PathBuf};

use anyhow::{Context, Result, ensure};
use jillclimb_engine::Engine;
use jillclimb_report::Comparisons;
use serde_json::json;

const ENGINES: [Engine; 3] = [Engine::V8, Engine::Jsc, Engine::SpiderMonkey];
const TEST262: &str = include_str!("test262.raw.js");

fn test262(id: &str) -> Result<String> {
    let (file, mode) = id.rsplit_once(':').context("missing Test262 mode")?;
    ensure!(
        matches!(mode, "raw" | "module" | "sloppy" | "strict"),
        "invalid Test262 mode"
    );
    ensure!(
        Path::new(file)
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
            && !file.contains("_FIXTURE"),
        "invalid Test262 path"
    );
    let license = PathBuf::from(env::var("TEST262_LICENSE")?);
    let root = license.parent().context("missing Test262 root directory")?;
    let path = root.join("test").join(file);
    let source = fs::read_to_string(&path)?;
    let meta = source
        .split_once("/*---")
        .and_then(|(_, s)| s.split_once("---*/"))
        .context("missing Test262 frontmatter")?
        .0;
    let list = |field: &str| -> Vec<&str> {
        let mut lines = meta.lines().flat_map(|line| line.split('\r'));
        let Some(value) = lines.find_map(|line| line.strip_prefix(field)) else {
            return Vec::new();
        };
        if value.trim().is_empty() {
            lines.map_while(|s| s.trim().strip_prefix("- ")).collect()
        } else {
            value
                .trim()
                .trim_matches(['[', ']'])
                .split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .collect()
        }
    };
    let flags = list("flags:");
    let asynchronous = flags.contains(&"async");
    let mut harness = Vec::new();
    if !flags.contains(&"raw") {
        let prelude = ["assert.js", "sta.js"]
            .into_iter()
            .chain(asynchronous.then_some("doneprintHandle.js"));
        for name in prelude.chain(list("includes:")) {
            ensure!(
                !name.contains('/') && name.ends_with(".js"),
                "invalid Test262 harness file name"
            );
            harness.push(fs::read_to_string(root.join("harness").join(name))?);
        }
    }
    let mut fixtures = serde_json::Map::new();
    if mode == "module" || source.contains("import") {
        for entry in fs::read_dir(path.parent().context("missing test directory")?)? {
            let entry = entry?;
            let name = entry
                .file_name()
                .into_string()
                .map_err(|_| anyhow::anyhow!("fixture name is not UTF-8"))?;
            if name.contains("_FIXTURE") && name.ends_with(".js") {
                fixtures.insert(
                    format!("./{name}"),
                    fs::read_to_string(entry.path())?.into(),
                );
            }
        }
    }
    if mode != "module" && list("features:").contains(&"dynamic-import") {
        // The imported version of a strict script has no injected directive.
        let name = file.rsplit('/').next().context("missing test file name")?;
        fixtures.insert(format!("./{name}"), source.clone().into());
    }
    let input = json!({
        "source": source, "mode": mode, "harness": harness, "async": asynchronous,
        "path": env::current_dir()?.join(&path), "name": path.file_name().and_then(|s| s.to_str()),
        "fixtures": fixtures,
    });
    Ok(format!(
        include_str!("compare_cases/observe.js.in"),
        TEST262 = TEST262,
        input = input
    ))
}

fn observe(label: &str, id: &str, engine: Engine) -> Result<String> {
    match label {
        "//tests/conformance:test262" => engine.run(&test262(id)?),
        "//tests/conformance:parser" => jillclimb_parser_peer::observe(id, engine),
        _ => {
            let profile = label
                .rsplit_once(':')
                .and_then(|(_, name)| name.strip_suffix("_strict"));
            if let Some(profile) = profile
                && let Some(script) = jillclimb_supplemental::script(profile, id)?
            {
                return engine.run(&script);
            }
            Ok("Not comparable: no shell adapter for this case".to_owned())
        }
    }
}

/// The primary run owns the grade. Keep a failed peer visible independently.
#[test]
fn replay() -> Result<()> {
    let mut peers = Comparisons::new();
    let input = fs::read(env::var("CASES")?)?;
    let cases: Vec<(String, String)> = serde_json::from_slice(&input)?;
    for (label, id) in cases {
        let results = std::thread::scope(|scope| {
            let request = (label.as_str(), id.as_str());
            let pending =
                ENGINES.map(|engine| scope.spawn(move || observe(request.0, request.1, engine)));
            pending.map(|task| {
                task.join()
                    .unwrap()
                    .unwrap_or_else(|e| format!("Unavailable: {e}"))
            })
        });
        ensure!(
            peers
                .entry(label)
                .or_default()
                .insert(id, results)
                .is_none(),
            "duplicate comparison case"
        );
    }
    let out = PathBuf::from(env::var("TEST_UNDECLARED_OUTPUTS_DIR")?).join("peers.json");
    fs::write(out, serde_json::to_vec(&peers)?)?;
    Ok(())
}

/// Success requires completion, including the asynchronous callback. A
/// syntax-negative test must report its parse error rather than a generic pass.
#[test]
fn test262_modes() -> Result<()> {
    for engine in ENGINES {
        for id in [
            "language/expressions/await/await-non-promise.js:sloppy",
            "language/expressions/await/await-non-promise.js:strict",
            "language/module-code/eval-export-cls-semi.js:module",
            "language/module-code/instn-same-global.js:module",
        ] {
            let result = engine.run(&test262(id)?)?;
            assert_eq!(result, "completed without throwing", "{engine:?} {id}");
        }
        let script = test262("language/module-code/early-dup-export-dflt-id.js:module")?;
        let result = engine.run(&script)?;
        ensure!(
            result.starts_with("parse: SyntaxError"),
            "{engine:?}: {result}"
        );
    }
    Ok(())
}

/// Do not turn incomplete host support into a failure by the engine.
#[test]
fn host_limitations() -> Result<()> {
    let script = test262("language/import/import-bytes/bytes-from-json.js:module")?;
    let result = Engine::V8.run(&script)?;
    assert_eq!(
        result,
        "parsed; adapter limitation: no loader for type bytes"
    );
    assert!(
        observe("//tests/conformance:not_js", "unknown", Engine::V8)?.starts_with("Not comparable")
    );
    Ok(())
}

/// Pinned scripts exercise assertions, output matching and detached rejections.
#[test]
fn controls() -> Result<()> {
    for engine in ENGINES {
        for (profile, id) in [
            ("jerry", "tests/jerry/regexp-prototype-match.js"),
            ("mjsunit", "es6/iterator-prototype"),
            ("chakra", "test/Array/protoLookupWithGetters.js"),
            ("chakra", "test/Array/toLocaleString.js"),
        ] {
            let script = jillclimb_supplemental::script(profile, id)?.context("missing fixture")?;
            let result = engine.run(&script)?;
            ensure!(
                result.starts_with("mismatch:") || result.starts_with("threw "),
                "{engine:?} {profile}: {result}"
            );
        }
        let script = test262("staging/sm/async-functions/inner-caller.js:strict")?;
        let result = engine.run(&script)?;
        ensure!(result.contains("unhandled"), "{engine:?}: {result}");
    }
    test262("../harness/assert.js:strict").unwrap_err();
    Ok(())
}
