//! Assemble benchmark inputs from local snippets and pinned upstream files.
#![forbid(unsafe_code)]

use std::cell::Cell;
use std::collections::BTreeMap;
use std::env;
use std::fmt::Write;
use std::fs;
use std::path::{Path, PathBuf};

use jillclimb_benchmark_corpus::Corpus;

pub use jillclimb_benchmark_corpus::Script;

type Files = &'static [(&'static str, &'static str)];

pub struct Directory {
    pub name: &'static str,
    pub files: Files,
}

/// Track reads so a misspelled local filename fails the build.
pub struct Case<'a> {
    pub name: &'a str,
    files: BTreeMap<&'static str, (&'static str, Cell<bool>)>,
}

impl<'a> Case<'a> {
    fn open(name: &'a str, entries: Files) -> Self {
        let mut files = BTreeMap::new();
        for &(filename, body) in entries {
            assert!(!body.trim().is_empty(), "empty {name}/{filename}");
            files.insert(filename, (body, Cell::new(false)));
        }
        Self { name, files }
    }

    pub fn get(&self, filename: &str) -> Option<&'static str> {
        let (body, read) = self.files.get(filename)?;
        read.set(true);
        Some(body)
    }

    /// # Panics
    /// If the case directory lacks the named file.
    pub fn require(&self, filename: &str) -> &'static str {
        self.get(filename)
            .unwrap_or_else(|| panic!("{} missing {filename}", self.name))
    }
}

#[derive(Clone, Copy)]
pub struct ScriptSuite {
    pub name: &'static str,
    pub count: usize,
    /// Focused Divan selection. Fixed runs default to the entire suite.
    pub defaults: &'static str,
    pub directories: &'static [Directory],
    /// The driver lists all cases in shard order, including those with no local files.
    pub inventory: fn(&Fixtures) -> Vec<String>,
    pub load: fn(&Fixtures, &Case<'_>) -> Script,
}

#[derive(Default)]
pub struct Fixtures(BTreeMap<String, PathBuf>);

impl Fixtures {
    /// # Panics
    /// If the manifest is unreadable, malformed or repeats an existing path.
    pub fn add_manifest(&mut self, manifest: impl AsRef<Path>) {
        let manifest = manifest.as_ref();
        let root = manifest.parent().unwrap();
        for row in fs::read_to_string(manifest).unwrap().lines() {
            let (path, _) = row.split_once('\t').unwrap();
            assert!(
                self.0.insert(path.to_owned(), root.join(path)).is_none(),
                "duplicate {path}"
            );
        }
    }

    /// # Panics
    /// If the fixture isn't listed in a pinned manifest.
    pub fn path(&self, key: &str) -> &Path {
        self.0
            .get(key)
            .unwrap_or_else(|| panic!("unknown fixture {key}"))
    }

    /// # Panics
    /// If the text fixture is missing or unreadable.
    pub fn read(&self, key: &str) -> String {
        text(self.path(key))
    }

    /// # Panics
    /// If an upstream script is unlisted or unreadable.
    pub fn script(&self, files: &[&str], prefix: &str, suffix: &str) -> Script {
        script(files.iter().map(|key| self.path(key)), prefix, suffix)
    }
}

/// # Panics
/// If a file is empty or unreadable.
pub fn text(path: impl AsRef<Path>) -> String {
    let path = path.as_ref();
    let body = fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    assert!(!body.trim().is_empty(), "empty {}", path.display());
    body
}

/// # Panics
/// If an input script is empty or unreadable.
pub fn script(
    files: impl IntoIterator<Item = impl AsRef<Path>>,
    prefix: &str,
    suffix: &str,
) -> Script {
    let mut source = String::from(prefix);
    for path in files {
        source.push('\n');
        source.push_str(&text(path));
    }
    source.push('\n');
    source.push_str(suffix);
    Script {
        source,
        assets: Vec::new(),
        note: String::new(),
    }
}

/// The order of the buffers must match the slots in the guest asset shim.
///
/// # Panics
/// If the asset list is empty or a fixture is missing or malformed.
pub fn wasm(script: &str, files: &[(&str, impl AsRef<Path>)], note: &str) -> Script {
    assert!(!files.is_empty());
    let mut assets = Vec::new();
    let mut source = String::from(include_str!("lib_cases/assets.raw.js"));
    for (key, path) in files {
        let path = path.as_ref();
        let bytes = fs::read(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        let bytes = if path.extension().is_some_and(|ext| ext == "z") {
            miniz_oxide::inflate::decompress_to_vec_zlib(&bytes).expect("invalid deflate asset")
        } else {
            bytes
        };
        writeln!(
            source,
            include_str!("lib_cases/asset.js.in"),
            bytes.len(),
            assets.len(),
            key = key
        )
        .unwrap();
        assets.push(bytes);
    }
    source.push_str(include_str!("lib_cases/unknown_asset.raw.js"));
    source.push_str(script);
    Script {
        source,
        assets,
        note: note.to_owned(),
    }
}

/// # Panics
/// If the Bazel recipe cannot be read or the case cannot be written.
pub fn assemble(load: impl FnOnce(&str) -> Script) {
    let [_, out, params] = env::args_os()
        .collect::<Vec<_>>()
        .try_into()
        .expect("expected case directory and recipe");
    let recipe = fs::read_to_string(params).expect("could not read case recipe");
    load(&recipe)
        .write(Path::new(&out))
        .expect("could not write benchmark case");
}

/// # Panics
/// If the inventory is invalid, local case files are missing or unused, or I/O fails.
pub fn generate(suite: ScriptSuite) {
    let mut args = env::args_os().skip(1);
    let root = PathBuf::from(args.next().expect("missing output directory"));
    let mut fixtures = Fixtures::default();
    for manifest in args {
        fixtures.add_manifest(manifest);
    }
    let names = (suite.inventory)(&fixtures);
    assert_eq!(
        names.len(),
        suite.count,
        "incomplete {} inventory",
        suite.name
    );
    let mut files_by_case: BTreeMap<_, Files> = BTreeMap::new();
    for name in &names {
        assert!(
            !name.is_empty()
                && name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_')),
            "invalid case name {name:?}"
        );
        assert!(
            files_by_case.insert(name.as_str(), &[]).is_none(),
            "duplicate case {name}"
        );
    }
    for directory in suite.directories {
        let files = files_by_case
            .get_mut(directory.name)
            .unwrap_or_else(|| panic!("{} missing from inventory", directory.name));
        *files = directory.files;
    }
    let scripts = names.iter().map(|name| {
        let case = Case::open(name, files_by_case[name.as_str()]);
        let script = (suite.load)(&fixtures, &case);
        for (filename, (_, read)) in &case.files {
            assert!(read.get(), "unused case file {}/{filename}", case.name);
        }
        (case.name, script)
    });
    Corpus::write(&root, suite.name, suite.defaults, scripts)
        .expect("could not write benchmark inputs");
}
