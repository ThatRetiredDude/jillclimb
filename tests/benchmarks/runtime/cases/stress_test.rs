//! Check what each stress comparison holds constant in the materialized fixtures.
#![forbid(unsafe_code)]
#![cfg(test)]

mod generator;

use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::path::PathBuf;
use std::sync::LazyLock;

use serde::Deserialize;
use serde_json::{Value, from_str};

use crate::generator::json::{array, object, value};
use crate::generator::materialize;

// Inspect the same NUL-separated fields both engines receive.
static INPUTS: LazyLock<PathBuf> = LazyLock::new(|| {
    let dir = PathBuf::from(env::var_os("TEST_TMPDIR").unwrap()).join("inputs");
    materialize(dir.clone()).unwrap();
    dir
});

struct Fixture {
    source: String,
    output_digest: String,
    peak: usize,
    bindings: usize,
    requests: Vec<Request>,
    initial: BTreeMap<String, Value>,
}

impl Fixture {
    fn read(name: &str) -> Self {
        let path = INPUTS.join(name);
        let data = fs::read_to_string(path).unwrap_or_else(|e| panic!("{name}: {e}"));
        let mut fields = data.split('\0');
        let mut next = || fields.next().expect("incomplete fixture");
        let source = next().to_owned();
        let output_digest = next().to_owned();
        let (peak, events): (usize, Vec<Vec<Value>>) = from_str(next()).unwrap();
        let plan: Plan = from_str(next()).unwrap();
        let names: Vec<&str> = from_str(next()).unwrap();
        let _catalog = next();
        let mut requests = Vec::new();
        for event in events {
            match event.as_slice() {
                [op, index, tool, args] if op == "call" => {
                    assert_eq!(*index, requests.len());
                    let (ticks, reject) = plan.steps[requests.len()];
                    assert!(!reject);
                    requests.push(Request {
                        tool: tool.as_str().unwrap().to_owned(),
                        args: args.as_str().unwrap().to_owned(),
                        ticks,
                        reply: next().to_owned(),
                    });
                }
                [op, _, _] if op == "fulfill" => {}
                _ => panic!("unexpected event in {name}"),
            }
        }
        assert_eq!(requests.len(), plan.steps.len());
        let initial = plan
            .keys
            .into_iter()
            .map(|key| (key, from_str(next()).unwrap()))
            .collect();
        assert!(fields.next().is_none());
        Self {
            source,
            output_digest,
            peak,
            bindings: names.len(),
            requests,
            initial,
        }
    }
}

#[derive(Deserialize)]
struct Plan {
    steps: Vec<(usize, bool)>,
    keys: Vec<String>,
}

#[derive(PartialEq)]
struct Request {
    tool: String,
    args: String,
    ticks: usize,
    reply: String,
}

/// Only width and consumption may vary. A zero delay would defeat overlap.
#[test]
fn barriers() {
    let first = Fixture::read("batch-22x1-deliver");
    assert_eq!(first.requests.len(), 22);
    assert!(first.requests.iter().all(|request| request.ticks > 0));
    for mode in ["deliver", "consume"] {
        let serial = Fixture::read(&format!("batch-22x1-{mode}"));
        for width in [1, 5, 22] {
            let name = format!("batch-22x{width}-{mode}");
            let batch = Fixture::read(&name);
            assert_eq!(batch.peak, width);
            assert_eq!(batch.bindings, 192);
            assert_eq!(batch.source, first.source);
            assert!(
                batch.requests.iter().eq(&first.requests),
                "different requests in {name}"
            );
            let mut initial = first.initial.clone();
            initial.insert("width".into(), width.into());
            initial.insert("consume".into(), (mode == "consume").into());
            assert_eq!(batch.initial, initial);
            assert_eq!(batch.output_digest, serial.output_digest);
        }
    }
}

/// Structured and JSON string representations must carry the same page.
#[test]
fn envelopes() {
    let batch = Fixture::read("batch-22x1-deliver");
    let reply: Value = from_str(&batch.requests[0].reply).unwrap();
    let page: Value = from_str(reply["content"][0]["text"].as_str().unwrap()).unwrap();
    for mode in ["deliver", "consume"] {
        let text = Fixture::read(&format!("envelope-text-{mode}"));
        for shape in ["text", "structured", "both"] {
            let name = format!("envelope-{shape}-{mode}");
            let single = Fixture::read(&name);
            assert_eq!(single.output_digest, text.output_digest);
            assert_eq!(single.source, batch.source);
            let [request] = single.requests.as_slice() else {
                panic!("expected one reply in {name}")
            };
            let payload: Value = from_str(&request.reply).unwrap();
            let structured = (shape != "text").then_some(&page);
            assert!(
                payload.get("structuredContent").eq(&structured),
                "wrong structured page in {name}"
            );
            if shape == "structured" {
                assert!(payload["content"].as_array().unwrap().is_empty());
            } else {
                assert!(
                    payload["content"].eq(&reply["content"]),
                    "wrong text page in {name}"
                );
            }
        }
    }
}

/// Catalog size changes without changing the first request or scan.
#[test]
fn catalogs() {
    for family in ["first-call", "scan"] {
        let first = Fixture::read(&format!("{family}-32"));
        for size in [32, 192, 768, 1_536, 2_304] {
            let name = format!("{family}-{size}");
            let sample = Fixture::read(&name);
            assert_eq!(sample.bindings, size);
            assert_eq!(sample.source, first.source);
            assert!(
                sample.requests.iter().eq(&first.requests),
                "different requests in {name}"
            );
        }
    }
}

/// Moving data out of the literal preserves the computation and result.
#[test]
fn local_data() {
    let literal = Fixture::read("local-literal");
    let load = Fixture::read("local-load");
    let rows = load.initial["rows"].to_string();
    assert_eq!(
        load.source.replace(r#"load("rows")"#, &rows),
        literal.source
    );
    assert_eq!(load.output_digest, literal.output_digest);
}

/// File count changes without changing raw or JSON-escaped byte length.
#[test]
fn patches() {
    let first = Fixture::read("patch-files-1");
    for files in [1, 2, 6] {
        let sample = Fixture::read(&format!("patch-files-{files}"));
        assert_eq!(sample.source, first.source);
        let patch = &sample.initial["patch"];
        let raw = patch.as_str().unwrap();
        let encoded = patch.to_string();
        assert_eq!(encoded, sample.requests[0].args);
        assert_eq!(raw.matches("*** Add File:").count(), files);
        assert_eq!((raw.len(), encoded.len()), (4_096, 4_112));
    }
}
/// Dynamic keys and nested values keep their escaping and insertion order.
#[test]
fn ordered_bytes() {
    let inner = object([("z\n", value("\0")), ("a", value(true))]);
    let rows = array([inner, array([value("東京"), value(3)])]);
    assert_eq!(rows.as_str(), r#"[{"z\n":"\u0000","a":true},["東京",3]]"#);
}
