//! Assemble one managed workload, including compilation and startup.
#![forbid(unsafe_code)]

use std::fmt::Write;

use jillclimb_benchmark_inputs::{assemble, text, wasm};
use serde::Deserialize;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Managed {
    setup: Option<String>,
    preloads: Vec<Preload>,
    driver: String,
    check: String,
    note: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Preload {
    key: String,
    file: String,
    path: String,
}

fn main() {
    assemble(|recipe| {
        let case: Managed = serde_json::from_str(recipe).expect("invalid managed Wasm recipe");
        let mut script = include_str!("shell.js").to_owned();
        if let Some(setup) = case.setup {
            script.push_str(&text(setup));
        }
        let mut buffers = Vec::new();
        for Preload { key, file, path } in &case.preloads {
            writeln!(
                script,
                include_str!("generate_cases/preload.js.in"),
                key = key,
                file = file
            )
            .unwrap();
            if matches!(file.rsplit('.').next(), Some("mjs" | "js")) {
                script.push_str(&module(file, &text(path)));
            } else {
                buffers.push((file.as_str(), path.as_str()));
            }
        }
        script.push_str(&text(case.driver));
        writeln!(
            script,
            include_str!("generate_cases/run.js.in"),
            result = text(case.check)
        )
        .unwrap();
        wasm(&script, &buffers, &case.note)
    });
}

// Expose the generated ES module entry points to the upstream driver within
// a Script realm. No module imports may access the filesystem or network.
fn module(file: &str, source: &str) -> String {
    let mut body = source.replace("import.meta", "moduleMeta");
    let exports = if let Some((prefix, names)) = body.rsplit_once("export{") {
        let (names, _) = names.split_once('}').expect("named exports");
        let names = names
            .split(',')
            .map(|s| {
                let (name, alias) = s.split_once(" as ").expect("generated export");
                format!("{alias}:{name}")
            })
            .collect::<Vec<_>>()
            .join(",");
        body.truncate(prefix.len());
        names
    } else if let Some((prefix, tail)) = body.split_once("export default ") {
        let (name, tail) = tail.split_once(';').expect("default export");
        let exports = format!("default:{name}");
        body = format!("{prefix}{tail}").replace("export const ", "const ");
        exports
    } else {
        body = body
            .replace("export async function ", "async function ")
            .replace("export const ", "const ");
        if file.starts_with("flute.") {
            "compile"
        } else {
            "instantiate"
        }
        .to_owned()
    };
    format!(
        include_str!("generate_cases/load_module.js.in"),
        file = file,
        body = body,
        exports = exports
    )
}
