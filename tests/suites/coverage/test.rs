//! Controls for the profile envelope. LLVM must still validate the payload.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::env;
use std::fs;
use std::path::PathBuf;

use jillclimb_coverage::{
    Action, Result, declaration_source, declare_child, profile_executable, register_child, sha256,
    source_record,
};

const ID: &str = "abababababababababababababababababababab";

fn action() -> Action<'static> {
    Action {
        run: "first",
        target: "//fixture:test",
        index: 0,
        shards: 2,
    }
}

fn directory(name: &str) -> Result<PathBuf> {
    let path = PathBuf::from(env::var("TEST_TMPDIR")?).join(name);
    fs::create_dir(&path)?;
    Ok(path)
}

fn image() -> Vec<u8> {
    let mut bytes = Vec::new();
    for word in [
        0xff6c_7072_6f66_7281_u64,
        10,
        32,
        1,
        0,
        1,
        0,
        0,
        0,
        1,
        0,
        0,
        0,
        0,
        0,
        2,
        20,
    ] {
        bytes.extend_from_slice(&word.to_le_bytes());
    }
    bytes.extend_from_slice(&[0xab; 20]);
    bytes.resize(240, 0);
    bytes[224] = 3;
    bytes
}

/// Empty code generation is ambiguous for generic functions. Source
/// eligibility requires only trait signatures, imports and type aliases.
#[test]
fn declarations_cannot_contain_executable_bodies() {
    let source = "#![no_std]\nuse core::future::Future;\n\
        pub trait Store: Sync { type Slots: AsRef<[u32]> + 'static;\n\
        // Comments may describe bodies {}\n\
        fn acquire(&self) -> impl Future<Output = Self::Slots> + Send; }\n\
        pub type Slots<T> = <T as Store>::Slots;";
    assert!(declaration_source(source));
    for addition in [
        "pub trait Other { fn ready() -> bool { true } }",
        "pub fn unused<T>() {}",
        "pub type Width = [u8; { const fn size() -> usize { 4 } size() }];",
        "pub trait Other { const READY: bool = true; }",
        "#[cfg(any())] pub fn unused() {}",
        "macro_rules! unused { () => {} }",
        "include!(\"body.rs\");",
        "mod child;",
    ] {
        assert!(
            !declaration_source(&format!("{source}\n{addition}")),
            "{addition}"
        );
    }
}

/// Bind the compiler's file hash to one complete path and both byte
/// lengths. A stale same-size source or a repeated record cannot match.
#[test]
fn exact_metadata_pairing() {
    let mut bytes = b"rust\0\0\0\x0a\0\0\x06./t.rs\xc1\x01.\xc1\x06./t.rs\xc1;\0 ".to_vec();
    let md5 = "0cc175b9c0f1b6a831c399e269772661";
    bytes.extend(0x0cc1_75b9_c0f1_b6a8_31c3_99e2_6977_2661_u128.to_be_bytes());
    bytes.extend([0; 17]);
    bytes.extend([1, 1, 1]);
    let agrees = |record: &[u8]| source_record(record, "t.rs", "a", md5);
    assert!(agrees(&bytes));
    assert!(!source_record(&bytes, "u.rs", "a", md5));
    assert!(!source_record(
        &bytes,
        "t.rs",
        "b",
        "92eb5ffee6ae2fec3ad71c777531578f"
    ));
    for i in 0..bytes.len() {
        assert!(!agrees(&bytes[..i]));
        bytes[i] ^= 1;
        assert!(!agrees(&bytes), "metadata byte {i}");
        bytes[i] ^= 1;
    }
    bytes.extend_from_within(..);
    assert!(!agrees(&bytes));
}

/// A seal covers the exact file set and the invocation, target, shard and exit status.
#[test]
fn sealed_action() -> Result<()> {
    let dir = directory("sealed")?;
    let name = dir.join(format!("7-{ID}.profraw"));
    fs::write(&name, image())?;
    declare_child(&dir, "fixture/child")?;
    assert_eq!(register_child(&dir, 8)?, "fixture/child");
    assert_eq!(
        register_child(&dir, 8).unwrap_err().kind(),
        std::io::ErrorKind::AlreadyExists
    );
    fs::write(dir.join(format!("8-{ID}.profraw")), image())?;
    action().seal(&dir, 7, 0)?;
    let profiles = action().open(&dir)?;
    assert_eq!(profiles.parent, 7);
    let children = profiles.children.unwrap();
    assert_eq!(children.program, "fixture/child\n");
    assert_eq!(children.raw[&8].verify(ID)?.hits, 3);
    let measured = profiles.primary.verify(ID)?;
    assert_eq!(measured.size, 240);
    assert_eq!(measured.hits, 3);
    for wrong in [
        Action {
            run: "second",
            ..action()
        },
        Action {
            target: "//other:test",
            ..action()
        },
        Action {
            index: 1,
            ..action()
        },
        Action {
            shards: 3,
            ..action()
        },
    ] {
        assert!(wrong.open(&dir).is_err());
    }
    assert!(action().seal(&dir, 7, 0).is_err());
    fs::write(dir.join("9.child"), "fixture/child\n")?;
    assert!(action().open(&dir).is_err());
    fs::remove_file(dir.join("9.child"))?;
    fs::remove_file(dir.join("8.child"))?;
    assert!(action().open(&dir).is_err());
    fs::write(dir.join("8.child"), "fixture/child\n")?;
    let mut changed = image();
    changed[224] = 1;
    fs::write(&name, changed)?;
    assert!(action().open(&dir).is_err());
    Ok(())
}

/// Even sealed repeated PIDs, missing parents, stray profiles and nonzero tests fail.
#[test]
fn process_identity() -> Result<()> {
    let name = format!("7-{ID}.profraw");
    for (index, extra) in [
        "7-other.profraw",
        "7.child",
        "9-unregistered.profraw",
        "07.child",
        "0.child",
        "unrecognized",
    ]
    .iter()
    .enumerate()
    {
        let dir = directory(&format!("pid{index}"))?;
        fs::write(dir.join(&name), image())?;
        fs::write(dir.join(extra), b"invalid")?;
        action().seal(&dir, 7, 0)?;
        assert!(action().open(&dir).is_err());
    }
    let failed = directory("failed")?;
    fs::write(failed.join(&name), image())?;
    action().seal(&failed, 7, 1)?;
    assert!(action().open(&failed).is_err());
    let missing = directory("missing")?;
    action().seal(&missing, 7, 0)?;
    assert!(action().open(&missing).is_err());
    Ok(())
}

/// LLVM can accept an empty input, appended padding or concatenated images.
/// Only one exact-length image with the expected ELF build ID is admissible.
#[test]
fn single_image() -> Result<()> {
    let good = image();
    let mut forged = vec![Vec::new(), good[..239].to_vec(), good.repeat(2)];
    let mut padded = good.clone();
    padded.extend_from_slice(&[0; 8]);
    forged.push(padded);
    for index in [0, 8, 16, 24, 31, 40, 96 + 8, 128, 136, 159] {
        let mut bad = good.clone();
        bad[index] ^= 0xff;
        forged.push(bad);
    }
    for (index, bad) in forged.iter().enumerate() {
        let dir = directory(&format!("image{index}"))?;
        fs::write(dir.join(format!("7-{ID}.profraw")), bad)?;
        action().seal(&dir, 7, 0)?;
        action().open(&dir)?.primary.verify(ID).unwrap_err();
    }
    Ok(())
}

/// Both host platforms must use SHA-256 and preserve the exact filename.
#[test]
fn digest_format() -> Result<()> {
    let dir = directory("hash")?;
    fs::write(dir.join("file"), b"abc")?;
    assert_eq!(
        sha256(&dir, ["file"])?,
        b"ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad  file\n"
    );
    Ok(())
}

/// A partial or foreign marker cannot stand in for the parent's declared child.
#[test]
fn atomic_child_identity() -> Result<()> {
    for (index, path) in ["", "wrong\n"].into_iter().enumerate() {
        let dir = directory(&format!("identity{index}"))?;
        fs::write(dir.join(format!("7-{ID}.profraw")), image())?;
        fs::write(dir.join(format!("8-{ID}.profraw")), image())?;
        declare_child(&dir, "expected")?;
        fs::write(dir.join("8.child"), path)?;
        action().seal(&dir, 7, 0)?;
        assert!(action().open(&dir).is_err());
    }
    Ok(())
}

/// A successful action and a complete sibling cannot excuse a lost profile.
#[test]
fn missing_registered_child() -> Result<()> {
    let dir = directory("lost")?;
    declare_child(&dir, "fixture/peer")?;
    register_child(&dir, 8)?;
    register_child(&dir, 9)?;
    fs::write(dir.join(format!("7-{ID}.profraw")), image())?;
    fs::write(dir.join(format!("9-{ID}.profraw")), image())?;
    action().seal(&dir, 7, 0)?;
    let Err(error) = action().open(&dir) else {
        panic!("accepted an incomplete set of subprocess profiles");
    };
    assert_eq!(error.to_string(), "missing subprocess profile for PID 8");
    Ok(())
}

/// Only the canonical runfile of the named profile may also be a test worker.
#[test]
fn supplemental_program_identity() {
    let profile = "//tests/conformance/additional/ryu:ryu";
    let worker = "tests/conformance/additional/ryu/ryu";
    assert!(profile_executable(profile, worker));
    for (label, path) in [
        (profile, "tests/conformance/additional/boa/boa"),
        (profile, "tests/conformance/additional/ryu/./ryu"),
        (profile, "tests/conformance/additional/ryu/ryu_strict"),
        ("//tests/conformance/additional/boa:ryu", worker),
        ("//tests/suites/ryu:ryu", "tests/suites/ryu/ryu"),
        (
            "//tests/conformance/additional/other:other",
            "tests/conformance/additional/other/other",
        ),
        ("//tests/conformance/additional/ryu", worker),
        ("//tests/conformance/additional/ryu:ryu_strict", worker),
    ] {
        assert!(!profile_executable(label, path), "{label} {path}");
    }
}

/// A restarted worker shares a build ID with the parent and predecessor.
/// Their counters stay separate, and even a freshly sealed loss is rejected.
#[test]
fn same_image_workers_require_every_process() -> Result<()> {
    let action = Action {
        target: "//tests/conformance/additional/ryu:ryu",
        ..action()
    };
    let worker = "tests/conformance/additional/ryu/ryu";
    assert!(profile_executable(action.target, worker));
    for lost in [false, true] {
        let dir = directory(if lost { "lost-worker" } else { "all-workers" })?;
        declare_child(&dir, worker)?;
        for (pid, hits) in [(7, 3), (8, 5), (9, 11)] {
            if pid != 7 {
                assert_eq!(register_child(&dir, pid)?, worker);
            }
            if !lost || pid != 8 {
                let mut raw = image();
                raw[224] = hits;
                fs::write(dir.join(format!("{pid}-{ID}.profraw")), raw)?;
            }
        }
        action.seal(&dir, 7, 0)?;
        if lost {
            let Err(error) = action.open(&dir) else {
                panic!("accepted a worker without its own raw profile");
            };
            assert_eq!(error.to_string(), "missing subprocess profile for PID 8");
        } else {
            let profiles = action.open(&dir)?;
            assert_eq!(profiles.primary.verify(ID)?.hits, 3);
            let children = profiles.children.unwrap();
            assert_eq!(children.raw.len(), 2);
            assert_eq!(children.raw[&8].verify(ID)?.hits, 5);
            assert_eq!(children.raw[&9].verify(ID)?.hits, 11);
        }
    }
    Ok(())
}
