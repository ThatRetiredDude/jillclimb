//! Single-agent JavaScript cases from the default `JetStream` 3.0 inventory.
#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

use jillclimb_benchmark_inputs::{Script, assemble, script, text};
use serde::Deserialize;

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Driver {
    Script(ScriptInputs),
    Preloaded(Preloaded),
    WebTooling(WebTooling),
    Wsl(Wsl),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ScriptInputs {
    files: Vec<PathBuf>,
    seed: Option<Seed>,
    setup: Option<PathBuf>,
    wrapper: Option<Wrapper>,
    run: PathBuf,
    substitutions: BTreeMap<String, String>,
}

impl ScriptInputs {
    fn build(self) -> Script {
        let (mut prefix, reset) = self.seed.map(|seed| seed.parts()).unwrap_or_default();
        if let Some(path) = self.setup {
            if !prefix.is_empty() {
                prefix.push('\n');
            }
            prefix.push_str(&text(&path));
        }
        if let Some(wrapper) = self.wrapper {
            // Bind the module handle returned by the first bundle.
            prefix = render(
                text(&wrapper.template)
                    .strip_suffix("{{bundle}}\n")
                    .expect("missing bundle slot"),
                &[("prefix", &prefix), ("shim", &text(&wrapper.shim))],
            );
        }
        let run = text(&self.run);
        let mut params: Vec<_> = self
            .substitutions
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        if !reset.is_empty() || run.contains("{{reset}}") {
            params.push(("reset", &reset));
        }
        script(self.files, &prefix, &render(&run, &params))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Seed {
    driver: PathBuf,
    reset: PathBuf,
    template: Option<PathBuf>,
}

impl Seed {
    fn parts(&self) -> (String, String) {
        let driver = text(&self.driver);
        let (_, method) = driver.split_once("addDeterministicRandom() {").unwrap();
        let random = method.split('`').nth(1).unwrap();
        let prefix = match &self.template {
            Some(path) => render(&text(path), &[("random", random)]),
            None => random.to_owned(),
        };
        (prefix, text(&self.reset))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Wrapper {
    template: PathBuf,
    shim: PathBuf,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Preloaded {
    files: Vec<PathBuf>,
    assets: Vec<(String, PathBuf)>,
    preload: PathBuf,
    scheduled: PathBuf,
    scheduling: Option<PathBuf>,
    iteration: PathBuf,
    check: PathBuf,
}

impl Preloaded {
    fn build(self) -> Script {
        // The scene loader can miss a completion if a synchronous callback
        // fires before the listener has been installed.
        let suffix = render(
            &text(&self.scheduled),
            &[
                (
                    "scheduling",
                    &self.scheduling.as_deref().map(text).unwrap_or_default(),
                ),
                ("iteration", &text(&self.iteration)),
                ("check", &text(&self.check)),
            ],
        );
        script(self.files, &preload(&self.preload, self.assets), &suffix)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WebTooling {
    driver: PathBuf,
    data: BTreeMap<String, PathBuf>,
    benchmark: PathBuf,
    preload: PathBuf,
    bundle: PathBuf,
    edit: Option<Edit>,
    run: PathBuf,
    check: PathBuf,
    note: String,
}

impl WebTooling {
    fn build(mut self) -> Script {
        let driver = text(&self.driver);
        let (_, rest) = driver.split_once("const WPT_FILE_NAMES = {\n").unwrap();
        let (assets, _) = rest.split_once("};").unwrap();
        let mut bindings = vec![("BUNDLE".to_owned(), self.bundle.clone())];
        for row in assets.lines() {
            let row = row
                .trim()
                .strip_prefix('"')
                .unwrap()
                .strip_suffix("\",")
                .unwrap();
            let (key, path) = row.split_once("\": \"").unwrap();
            if !key.ends_with(".wasm") {
                let file = take(
                    &mut self.data,
                    &format!("web-tooling-benchmark/third_party/{path}"),
                );
                bindings.push((key.to_owned(), file));
            }
        }
        assert!(
            self.data.is_empty(),
            "unused web tooling inputs {:?}",
            self.data
        );
        let mut prefix = preload(&self.preload, bindings);
        let files = [&self.bundle, &self.benchmark];
        let files = if let Some(edit) = self.edit {
            edit.append(&mut prefix, &text(&self.bundle));
            &files[1..]
        } else {
            &files[..]
        };
        // Upstream discards the result of runTest. Make the same call and
        // inspect its result before reporting success.
        let suffix = render(&text(&self.run), &[("check", &text(&self.check))]);
        let mut output = script(files, &prefix, &suffix);
        output.note = self.note;
        output
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Edit {
    target: PathBuf,
    replacement: PathBuf,
    setup: Option<PathBuf>,
}

impl Edit {
    fn append(&self, prefix: &mut String, source: &str) {
        let target = text(&self.target);
        let (before, after) = source.split_once(&target).expect("missing bundle match");
        assert!(!after.contains(&target), "ambiguous bundle match");
        if let Some(path) = &self.setup {
            prefix.push_str(&text(path));
        }
        prefix.push_str(before);
        prefix.push_str(&text(&self.replacement).replace("{{match}}", &target));
        prefix.push_str(after);
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Wsl {
    driver: PathBuf,
    files: BTreeMap<String, PathBuf>,
    run: PathBuf,
}

impl Wsl {
    fn build(mut self) -> Script {
        let driver = text(&self.driver);
        let sources = driver
            .lines()
            .filter_map(|line| line.trim().strip_prefix("\"./")?.strip_suffix("\","))
            .filter(|path| path.starts_with("WSL/"))
            .map(|path| take(&mut self.files, path));
        let output = script(sources, "", &text(&self.run));
        assert!(self.files.is_empty(), "unused WSL inputs {:?}", self.files);
        output
    }
}

fn main() {
    assemble(
        |recipe| match serde_json::from_str(recipe).expect("invalid JetStream recipe") {
            Driver::Script(inputs) => inputs.build(),
            Driver::Preloaded(inputs) => inputs.build(),
            Driver::WebTooling(inputs) => inputs.build(),
            Driver::Wsl(inputs) => inputs.build(),
        },
    );
}

fn take(files: &mut BTreeMap<String, PathBuf>, path: &str) -> PathBuf {
    files
        .remove(path)
        .unwrap_or_else(|| panic!("missing or repeated {path}"))
}

// Substitute only in the template. Guest strings may themselves contain a slot.
fn render(template: &str, params: &[(&str, &str)]) -> String {
    for (key, _) in params {
        assert!(
            template.contains(&format!("{{{{{key}}}}}")),
            "missing slot {key}"
        );
    }
    let mut parts = template.split("{{");
    let mut out = parts.next().unwrap().to_owned();
    for part in parts {
        let (key, after) = part.split_once("}}").expect("unclosed template slot");
        let (_, value) = params
            .iter()
            .find(|(k, _)| *k == key)
            .unwrap_or_else(|| panic!("unknown slot {key}"));
        out.push_str(value);
        out.push_str(after);
    }
    out
}

fn preload(template: &Path, assets: Vec<(String, PathBuf)>) -> String {
    let mut prefix = text(template);
    for (key, path) in assets {
        write!(prefix, "{key:?}:\"").unwrap();
        if path.extension().is_some_and(|ext| ext == "glb") {
            for b in fs::read(&path).unwrap() {
                write!(prefix, "{b:02x}").unwrap();
            }
        } else {
            for c in text(&path).chars() {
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
    prefix.push_str("}};\n");
    prefix
}
