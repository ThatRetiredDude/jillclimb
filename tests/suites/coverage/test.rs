//! Controls for the profile envelope. LLVM must still validate the payload.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::env;
use std::fs;
use std::path::PathBuf;

use jillclimb_coverage::{Action, Result, declare_child, register_child, sha256};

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
