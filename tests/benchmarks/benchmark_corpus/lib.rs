//! Fixed and Divan runners consume the same Bazel tree. The manifest
//! determines shard order. Read source and buffers only after selection.
#![forbid(unsafe_code)]

use std::env;
use std::fmt;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

const MANIFEST: &str = "manifest.tsv";
const DETAILS: &str = "details.tsv";
const SOURCE: &str = "source.js";

pub struct Corpus {
    pub name: String,
    pub defaults: String,
    pub cases: Vec<Entry>,
}

impl Corpus {
    /// # Errors
    /// If writing the manifest or an input fails.
    ///
    /// # Panics
    /// If a detail string cannot be represented in the metrics TSV.
    pub fn write<'a>(
        root: &Path,
        suite: &str,
        defaults: &str,
        scripts: impl ExactSizeIterator<Item = (&'a str, Script)>,
    ) -> io::Result<()> {
        fs::create_dir_all(root)?;
        let mut out = File::create(root.join(MANIFEST))?;
        writeln!(out, "{suite}\t{}\t{defaults}", scripts.len())?;
        for (name, script) in scripts {
            script.write(&root.join(name))?;
            writeln!(out, "{name}")?;
        }
        Ok(())
    }

    /// # Panics
    /// If the generated manifest is missing, malformed or truncated.
    pub fn open() -> Self {
        let path = PathBuf::from(env::var_os("BENCH_MANIFEST").expect("missing BENCH_MANIFEST"));
        let root = path.parent().unwrap();
        let manifest = fs::read_to_string(&path).expect("missing script manifest");
        let mut rows = manifest.lines();
        let [suite, count, defaults]: [&str; 3] = rows
            .next()
            .expect("empty script manifest")
            .split('\t')
            .collect::<Vec<_>>()
            .try_into()
            .expect("invalid manifest header");
        let cases: Vec<_> = rows
            .map(|id| Entry {
                name: id.to_owned(),
                dir: root.join(id),
            })
            .collect();
        assert_eq!(
            cases.len(),
            count.parse::<usize>().unwrap(),
            "incomplete script manifest"
        );
        Self {
            name: suite.to_owned(),
            defaults: defaults.to_owned(),
            cases,
        }
    }
}

pub struct Entry {
    pub name: String,
    dir: PathBuf,
}

impl Entry {
    /// # Panics
    /// If a file in the generated tree is missing, malformed or unreadable.
    pub fn load(&self) -> Script {
        let details = fs::read_to_string(self.dir.join(DETAILS)).unwrap();
        let (count, note) = details
            .strip_suffix('\n')
            .unwrap()
            .split_once('\t')
            .expect("invalid case details");
        Script {
            source: fs::read_to_string(self.dir.join(SOURCE)).unwrap(),
            assets: (0..count.parse().expect("invalid asset count"))
                .map(|i| fs::read(self.dir.join(asset(i))).unwrap())
                .collect(),
            note: note.to_owned(),
        }
    }
}

impl fmt::Display for Entry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.name.fmt(f)
    }
}

pub struct Script {
    pub source: String,
    pub assets: Vec<Vec<u8>>,
    pub note: String,
}

impl Script {
    /// # Errors
    /// If creating the directory or writing a file fails.
    ///
    /// # Panics
    /// If the note cannot be represented in the metrics TSV.
    pub fn write(&self, dir: &Path) -> io::Result<()> {
        assert!(!self.note.contains(['\t', '\r', '\n']), "invalid case note");
        fs::create_dir_all(dir)?;
        fs::write(
            dir.join(DETAILS),
            format!("{}\t{}\n", self.assets.len(), self.note),
        )?;
        fs::write(dir.join(SOURCE), &self.source)?;
        for (i, bytes) in self.assets.iter().enumerate() {
            fs::write(dir.join(asset(i)), bytes)?;
        }
        Ok(())
    }
}

/// # Panics
/// If Bazel did not supply the root of the suite’s fixture tree.
pub fn inputs() -> PathBuf {
    env::var_os("INPUTS")
        .expect("missing fixture directory")
        .into()
}

fn asset(index: usize) -> String {
    format!("asset-{index}")
}
