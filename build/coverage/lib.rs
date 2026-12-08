//! Evidence produced by one instrumented Bazel test action.
#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::error::Error;
use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::Command;

pub type Result<T> = std::result::Result<T, Box<dyn Error>>;

/// A PID is local to a single Bazel action, including its shard.
pub struct Action<'a> {
    pub run: &'a str,
    pub target: &'a str,
    pub index: usize,
    pub shards: usize,
}

impl Action<'_> {
    pub fn seal(&self, dir: &Path, parent: u32, code: u8) -> Result<()> {
        File::create_new(dir.join("action.tsv"))?
            .write_all(self.header(parent, code).as_bytes())?;
        let sums = checksums(dir)?;
        File::create_new(dir.join("SHA256SUMS"))?.write_all(&sums)?;
        Ok(())
    }

    pub fn open(&self, dir: &Path) -> Result<Profiles> {
        let sums = checksums(dir)?;
        if fs::read(dir.join("SHA256SUMS"))? != sums {
            return Err("test action seal mismatch".into());
        }
        let header = fs::read_to_string(dir.join("action.tsv"))?;
        let parent = pid(header.split('\t').nth(4).ok_or("missing parent PID")?)?;
        if self.run.is_empty() || self.index >= self.shards || header != self.header(parent, 0) {
            return Err(format!("failed, stale or misplaced action: {header:?}").into());
        }

        let mut children = BTreeMap::new();
        let mut raw = BTreeMap::new();
        for line in std::str::from_utf8(&sums)?.lines() {
            let (hash, name) = line.split_once("  ").ok_or("invalid checksum")?;
            if let Some(p) = name.strip_suffix(".child") {
                let id = pid(p)?;
                if id == parent
                    || children
                        .insert(id, fs::read_to_string(dir.join(name))?)
                        .is_some()
                {
                    return Err("duplicate launch PID".into());
                }
            } else if let Some(stem) = name.strip_suffix(".profraw") {
                let (p, id) = stem.split_once('-').ok_or("missing build ID")?;
                let profile = Raw {
                    path: dir.join(name),
                    sha256: hash.to_owned(),
                    id: id.to_owned(),
                };
                if raw.insert(pid(p)?, profile).is_some() {
                    return Err("duplicate profile PID".into());
                }
            } else if !matches!(name, "action.tsv" | "programs.sha256" | "child.path") {
                return Err(format!("unexpected output {name}").into());
            }
        }
        let primary = raw.remove(&parent).ok_or("missing parent profile")?;
        if let Some(id) = children.keys().find(|id| !raw.contains_key(*id)) {
            return Err(format!("missing subprocess profile for PID {id}").into());
        }
        if raw.len() != children.len() {
            return Err("unregistered child".into());
        }
        let declaration = dir.join("child.path");
        let children = if declaration.try_exists()? || !children.is_empty() {
            let program = fs::read_to_string(declaration)?;
            if children.is_empty() || children.values().any(|record| *record != program) {
                return Err("missing or inconsistent child receipts".into());
            }
            Some(Children { program, raw })
        } else {
            None
        };
        Ok(Profiles {
            parent,
            primary,
            children,
        })
    }

    fn header(&self, parent: u32, code: u8) -> String {
        format!(
            "{}\t{}\t{}\t{}\t{parent}\t{code}\n",
            self.run, self.target, self.index, self.shards
        )
    }
}

pub struct Profiles {
    pub parent: u32,
    pub primary: Raw,
    pub children: Option<Children>,
}

/// Every registered launch of this program has a distinct sealed raw image.
pub struct Children {
    pub program: String,
    pub raw: BTreeMap<u32, Raw>,
}

pub struct Raw {
    pub path: PathBuf,
    pub sha256: String,
    id: String,
}

impl Raw {
    /// LLVM accepts concatenated profiles and trailing padding. Require exactly
    /// one frontend image from the pinned LLVM 22 Linux 64-bit writer.
    /// See llvm/include/llvm/ProfileData/InstrProfData.inc (raw version 10).
    pub fn verify(&self, binary_id: &str) -> Result<Measurement> {
        let mut file = File::open(&self.path)?;
        let mut header = [0; 160];
        file.read_exact(&mut header)?;
        let mut words = [0; 17];
        for (word, bytes) in words.iter_mut().zip(header.as_chunks::<8>().0) {
            *word = u64::from_le_bytes(*bytes);
        }
        let [
            0xff6c_7072_6f66_7281,
            10,
            32,
            functions,
            0,
            counters,
            0,
            0,
            0,
            names,
            _,
            _,
            _,
            0,
            0,
            2,
            20,
        ] = words
        else {
            return Err("unsupported raw profile header".into());
        };
        if self.id != binary_id || hex(&header[136..156]) != binary_id || header[156..] != [0; 4] {
            return Err("profile build ID mismatch".into());
        }
        let size = file.metadata()?.len();
        let extent = 160
            + u128::from(functions) * 64
            + u128::from(counters) * 8
            + u128::from(names).next_multiple_of(8);
        if functions == 0 || counters == 0 || names == 0 || u128::from(size) != extent {
            return Err("invalid raw profile extent".into());
        }
        // The extent check bounds the offset and total number of counters.
        // Match their sum against llvm-profdata after merging.
        file.seek(SeekFrom::Start(160 + functions * 64))?;
        let mut buffer = [0; 4096];
        let mut remaining = counters;
        let mut hits = 0;
        while remaining != 0 {
            let count = remaining.min(512);
            let batch = &mut buffer[..usize::try_from(count * 8)?];
            file.read_exact(batch)?;
            for &counter in batch.as_chunks::<8>().0 {
                hits += u128::from(u64::from_le_bytes(counter));
            }
            remaining -= count;
        }
        Ok(Measurement { size, hits })
    }
}

#[derive(Debug)]
pub struct Measurement {
    pub size: u64,
    pub hits: u128,
}

/// The parent finishes writing the declaration before starting the test.
pub fn declare_child(dir: &Path, path: &str) -> io::Result<()> {
    writeln!(File::create_new(dir.join("child.path"))?, "{path}")
}

/// A child may be killed at any point. Publish the entire receipt atomically
/// and fail on PID reuse. Read the program name from that same receipt.
pub fn register_child(dir: &Path, pid: u32) -> io::Result<String> {
    let record = dir.join(format!("{pid}.child"));
    fs::hard_link(dir.join("child.path"), &record)?;
    let mut name = fs::read_to_string(record)?;
    if name.pop() != Some('\n') || name.is_empty() {
        return Err(io::Error::other("incomplete program declaration"));
    }
    Ok(name)
}

pub fn hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut result = String::new();
    for &byte in bytes {
        result.push(char::from(HEX[usize::from(byte >> 4)]));
        result.push(char::from(HEX[usize::from(byte & 15)]));
    }
    result
}

fn pid(text: &str) -> Result<u32> {
    let value = text.parse::<u32>()?;
    if value == 0 || value.to_string() != text {
        return Err("invalid PID".into());
    }
    Ok(value)
}

// Recompute the sorted list itself. sha256sum -c would miss extra files.
fn checksums(dir: &Path) -> Result<Vec<u8>> {
    let mut names = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        if !entry.file_type()?.is_file() {
            return Err("non-file action output".into());
        }
        if entry.file_name() != "SHA256SUMS" {
            names.push(entry.file_name());
        }
    }
    names.sort();
    sha256(dir, names)
}

pub fn sha256(dir: &Path, names: impl IntoIterator<Item = impl AsRef<OsStr>>) -> Result<Vec<u8>> {
    // The uninstrumented envelope tests also run on macOS.
    let mut checksum = if std::env::consts::OS == "macos" {
        let mut command = Command::new("shasum");
        command.args(["-a", "256"]);
        command
    } else {
        Command::new("sha256sum")
    };
    let sums = checksum.current_dir(dir).arg("--").args(names).output()?;
    if !sums.status.success() || !sums.stderr.is_empty() {
        return Err("could not hash action outputs".into());
    }
    Ok(sums.stdout)
}
