//! Evidence produced by one instrumented Bazel test action.
#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};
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
            return Err("profile from an unregistered subprocess".into());
        }
        let declaration = dir.join("child.path");
        let children = if declaration.try_exists()? || !children.is_empty() {
            let program = fs::read_to_string(declaration)?;
            if children.is_empty() || children.values().any(|record| *record != program) {
                return Err("missing or inconsistent subprocess launch records".into());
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
            return Err("invalid raw profile size or empty section".into());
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

/// Only the named supplemental tests may launch their own test executable.
/// Bazel supplies the same list it uses for the ordinary and strict suites.
pub fn profile_executable(label: &str, short: &str) -> bool {
    let Some((package, name)) = label.strip_prefix("//").and_then(|s| s.split_once(':')) else {
        return false;
    };
    package.strip_prefix("tests/conformance/additional/") == Some(name)
        && env!("JILLCLIMB_COVERAGE_PROFILES")
            .split(' ')
            .any(|n| n == name)
        && short == format!("{package}/{name}")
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
            return Err("action outputs must be regular files".into());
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

/// A conservative subset of already compiled, single-module Rust. Only
/// public traits can open braces. Their members must end in semicolons.
/// Reject macros, further attributes, const items and external modules.
pub fn declaration_source(source: &str) -> bool {
    let mut lines = source
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with("//"));
    if lines.next() != Some("#![no_std]") {
        return false;
    }
    let mut text = String::new();
    for line in lines {
        text.push_str(line);
        text.push(' ');
    }
    let text = text.replace("'static", "");
    if !text
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b" _<>=&():,+-;{}[]".contains(&b))
        || text
            .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
            .any(|word| matches!(word, "const" | "static" | "extern" | "mod" | "unsafe"))
    {
        return false;
    }
    let mut inside = false;
    let mut found = false;
    for part in text.trim().split_inclusive(['{', '}', ';']) {
        let item = part.trim();
        if !inside && item.starts_with("pub trait ") && item.ends_with('{') {
            inside = true;
            found = true;
        } else if inside && item == "}" {
            inside = false;
        } else {
            let valid = if inside {
                item.starts_with("fn ") || item.starts_with("type ")
            } else {
                item.starts_with("use ") || item.starts_with("pub type ")
            };
            if !valid || !item.ends_with(';') {
                return false;
            }
        }
    }
    found && !inside
}

/// Corroborate the immutable build using the pinned rustc file and link
/// records. An unused macro and a bodyless trait may have identical objects.
/// Require the unique paired paths, MD5, original and normalized lengths,
/// line count and linked unit. Unknown metadata layouts fail closed.
pub fn metadata_agrees(
    metadata: &[u8],
    link: &[u8],
    source: &str,
    text: &str,
    member: &str,
    md5: &str,
) -> bool {
    let Some(records) = metadata_payload(metadata, ".rmeta") else {
        return false;
    };
    let Some(units) = metadata_payload(link, ".rmeta-link") else {
        return false;
    };
    let mut expected = vec![1];
    rust_string(&mut expected, member);
    if units != expected {
        return false;
    }
    source_record(records, source, text, md5)
}

/// Match one remapped `SourceFile` in the rustc metadata section. The
/// supplied digest comes from the source file in the clean checkout.
pub fn source_record(records: &[u8], source: &str, text: &str, md5: &str) -> bool {
    let path = format!("./{source}");
    if !records.starts_with(b"rust\0\0\0\x0a")
        || records
            .windows(path.len())
            .filter(|s| *s == path.as_bytes())
            .count()
            != 2
    {
        return false;
    }
    let mut prefix = vec![0, 0];
    rust_string(&mut prefix, &path);
    rust_string(&mut prefix, ".");
    rust_string(&mut prefix, &path);
    prefix.extend_from_slice(&[0x3b, 0, 32]);
    let Some(at) = records.windows(prefix.len()).position(|s| s == prefix) else {
        return false;
    };
    let Some((raw, rest)) = records[at + prefix.len()..].split_at_checked(16) else {
        return false;
    };
    let mut suffix = vec![0; 17];
    for n in [text.len(), text.len(), text.lines().count()] {
        rust_number(&mut suffix, n);
    }
    hex(raw) == md5 && rest.starts_with(&suffix)
}

fn rust_string(output: &mut Vec<u8>, data: &str) {
    rust_number(output, data.len());
    output.extend_from_slice(data.as_bytes());
    output.push(0xc1);
}

fn rust_number(output: &mut Vec<u8>, mut n: usize) {
    while n >= 128 {
        output.push((n as u8) | 0x80);
        n >>= 7;
    }
    output.push(n as u8);
}

/// Bind exact bodyless roots to the completed collector inputs. A seal
/// detects stale or incomplete evidence. It cannot authenticate a build.
pub fn declaration_seal(root: &Path, dir: &Path, sources: &BTreeSet<String>) -> Result<Vec<u8>> {
    if sources.is_empty() {
        return Err("empty declaration inventory".into());
    }
    let configured = fs::read_to_string(dir.join("objects.tsv"))?;
    let members = fs::read_to_string(dir.join("members.tsv"))?;
    let hashes = fs::read_to_string(dir.join("objects.sha256"))?;
    let paths = hashes
        .lines()
        .filter_map(|s| s.split_once("  ").map(|(_, p)| p))
        .collect::<BTreeSet<_>>();
    let mut paired = Vec::new();
    for source in sources {
        let package = source
            .strip_suffix("/lib.rs")
            .ok_or("unexpected declaration root")?;
        let name = package.rsplit('/').next().ok_or("missing package")?;
        let label = format!("//{package}:{name}\t");
        // cquery can repeat the same configured row. Different rows for
        // one label or multiple extracted members cannot establish identity.
        let mut rows = configured.lines().filter_map(|s| s.strip_prefix(&label));
        let row = rows.next().ok_or("missing declaration library")?;
        let fields: Vec<_> = row.split('\t').collect();
        let ["library", crate_name, path, short, "0", "-"] = fields.as_slice() else {
            return Err("invalid declaration library".into());
        };
        let mut entries = members.lines().filter_map(|s| s.strip_prefix(&label));
        let member = entries
            .next()
            .and_then(|s| s.strip_prefix("-\t"))
            .ok_or("missing declaration object")?;
        let stem = short
            .strip_prefix(&format!("{package}/lib"))
            .and_then(|s| s.strip_suffix(".rlib"))
            .ok_or("invalid archive name")?;
        let object = root.join(member);
        let filename = object
            .file_name()
            .and_then(|s| s.to_str())
            .ok_or("missing member name")?;
        let unit = filename
            .strip_prefix(&format!("{stem}."))
            .and_then(|s| s.strip_suffix(".rcgu.o"))
            .ok_or("wrong archive member")?;
        if !package.starts_with("jillclimb/")
            || *crate_name != format!("jillclimb_{name}")
            || !stem.starts_with(&format!("{crate_name}-"))
            || !unit.starts_with(&format!("{crate_name}."))
            || !path.starts_with("bazel-out/")
            || !path.ends_with(&format!("/bin/{short}"))
            || rows.any(|other| other != row)
            || entries.next().is_some()
            || !paths.contains(path)
            || !paths.contains(member)
            || object.canonicalize()? != dir.join("archive").join(filename).canonicalize()?
        {
            return Err(format!("mismatched declaration inventory for {source}").into());
        }
        if !empty_unit(&fs::read(&object)?, unit) {
            return Err(format!("unexpected declaration object for {source}").into());
        }
        paired.extend([source.as_str(), path]);
    }
    let mut seal = sha256(root, paired)?;
    seal.extend(sha256(
        dir,
        [
            "roots.txt",
            "tracked.txt",
            "run.txt",
            "targets.txt",
            "objects.tsv",
            "members.tsv",
            "objects.sha256",
            "receipts.tsv",
            "profiles.txt",
            "archive.lcov",
            "empty.lcov",
            "coverage.lcov",
            "llvm-report.txt",
        ],
    )?);
    Ok(seal)
}

/// The pinned compiler emits ELF64 metadata and object members with
/// different section names. Accept exactly the expected table with no
/// other section, including non-allocated LLVM maps for generic functions.
fn sections<'a>(
    bytes: &'a [u8],
    names_index: u8,
    layout: [(&str, u32, u64); 5],
) -> Option<[&'a [u8]; 5]> {
    let header = bytes.first_chunk::<64>()?;
    if !header.starts_with(b"\x7fELF\x02\x01\x01")
        || header[16..18] != [1, 0]
        || header[52..] != [64, 0, 0, 0, 0, 0, 64, 0, 6, 0, names_index, 0]
    {
        return None;
    }
    let offset = usize::try_from(u64::from_le_bytes(header[40..48].try_into().ok()?)).ok()?;
    let (body, headers) = bytes.split_at_checked(offset)?;
    let ([null, entries @ ..], []) = headers.as_chunks::<64>() else {
        return None;
    };
    if *null != [0; 64] || entries.len() != 5 {
        return None;
    }
    let mut data = [&[][..]; 5];
    let mut offsets = [0; 5];
    for (i, entry) in entries.iter().enumerate() {
        let (_, kind, flags) = layout[i];
        let (words, _) = entry.as_chunks::<8>();
        let tag = u64::from_le_bytes(words[0]);
        offsets[i] = tag as u32;
        if tag >> 32 != u64::from(kind) || u64::from_le_bytes(words[1]) != flags {
            return None;
        }
        let start = usize::try_from(u64::from_le_bytes(words[3])).ok()?;
        let size = usize::try_from(u64::from_le_bytes(words[4])).ok()?;
        data[i] = body.get(start..)?.get(..size)?;
    }
    let names = *data.get(usize::from(names_index.checked_sub(1)?))?;
    for (offset, (name, _, _)) in offsets.into_iter().zip(layout) {
        if string_at(names, offset)? != name.as_bytes() {
            return None;
        }
    }
    Some(data)
}

fn string_at(table: &[u8], pos: u32) -> Option<&[u8]> {
    let tail = table.get(pos as usize..)?;
    Some(&tail[..tail.iter().position(|&b| b == 0)?])
}

fn metadata_payload<'a>(bytes: &'a [u8], section: &str) -> Option<&'a [u8]> {
    let [_, data, symbols, strings, _] = sections(
        bytes,
        5,
        [
            (".note.gnu.property", 7, 0),
            (section, 1, 0x8000_0000),
            (".symtab", 2, 0),
            (".strtab", 3, 0),
            (".shstrtab", 3, 0),
        ],
    )?;
    if symbols != [0; 24] || strings != [0] {
        return None;
    }
    data.strip_suffix(b"rust-end-file")
}

fn empty_unit(bytes: &[u8], unit: &str) -> bool {
    let Some([strings, [], _, [], symbols]) = sections(
        bytes,
        1,
        [
            (".strtab", 3, 0),
            (".text", 1, 6),
            (".comment", 1, 48),
            (".note.GNU-stack", 1, 0),
            (".symtab", 2, 0),
        ],
    ) else {
        return false;
    };
    // Only the null and file symbols are present.
    let ([zero, file], []) = symbols.as_chunks::<24>() else {
        return false;
    };
    let name = u32::from_le_bytes([file[0], file[1], file[2], file[3]]);
    *zero == [0; 24]
        && file[4..8] == [4, 0, 0xf1, 0xff]
        && file[8..] == [0; 16]
        && string_at(strings, name) == Some(unit.as_bytes())
}
