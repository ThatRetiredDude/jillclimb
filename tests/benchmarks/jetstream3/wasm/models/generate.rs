//! Run one `JetStream` iteration with resources fixed to pinned files.
#![forbid(unsafe_code)]

use std::fmt::Write;

use jillclimb_benchmark_inputs::{assemble, text, wasm};
use serde::Deserialize;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Model {
    resources: Vec<Resource>,
    scripts: Vec<String>,
    shim: Option<String>,
    check: String,
    note: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Resource {
    key: String,
    url: String,
    path: String,
    exports: Option<String>,
}

fn main() {
    assemble(|recipe| {
        let case: Model = serde_json::from_str(recipe).expect("invalid Wasm model recipe");
        let mut source = include_str!("generate_cases/preload.js").to_owned();
        let mut files = Vec::new();
        for r in &case.resources {
            writeln!(
                source,
                include_str!("generate_cases/preload.js.in"),
                key = r.key,
                path = r.url
            )
            .unwrap();
            files.push((r.key.as_str(), r.path.as_str()));
        }
        for path in case.scripts {
            source.push_str(&text(path));
            source.push_str("\n;\n");
        }
        if let Some(shim) = case.shim {
            modules(&mut source, &text(shim), &case.resources);
        }
        source.push_str(include_str!("generate_cases/run.raw.js"));
        source.push_str(&text(case.check));
        source.push_str(include_str!("generate_cases/catch.raw.js"));
        wasm(&source, &files, &case.note)
    });
}

// Keep bundles lazy and strict, with only the exports requested by the driver.
fn modules(source: &mut String, mut shim: &str, resources: &[Resource]) {
    for r in resources {
        let Some(exports) = &r.exports else { continue };
        let (head, rest) = shim
            .split_once(&format!("@{}.path@", r.key))
            .expect("missing module path");
        source.push_str(head);
        source.push_str(&r.url);
        let (head, rest) = rest
            .split_once(&format!("@{}.body@", r.key))
            .expect("missing module body");
        source.push_str(head);
        let bundle = text(&r.path);
        let (body, _) = bundle
            .rsplit_once(&format!("\n{exports}"))
            .expect("missing pinned export");
        source.push_str(&body.replace("import.meta", "moduleMeta").replace(
            "import(/*webpackIgnore:true*/e)",
            "JetStream.dynamicImport(e)",
        ));
        shim = rest;
    }
    source.push_str(shim);
}
