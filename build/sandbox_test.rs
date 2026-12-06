#![forbid(unsafe_code)]
#![cfg(test)]

use std::env;
#[cfg(feature = "hermetic")]
use std::{fs, path::Path};

/// Build tools must be reachable without the parent's configuration or network.
#[cfg(feature = "hermetic")]
#[test]
fn isolated_filesystem_and_network() {
    assert!(Path::new("/bin/bash").is_file());
    assert!(Path::new("/usr/bin/awk").is_file());
    for path in ["/etc/passwd", "/etc/resolv.conf", "/etc/hostname"] {
        assert!(!Path::new(path).try_exists().unwrap(), "{path}");
    }
    let devices = fs::read_to_string("/proc/net/dev").unwrap();
    let mut names = Vec::new();
    for line in devices.lines().skip(2) {
        let (name, _) = line.split_once(':').unwrap();
        names.push(name.trim());
    }
    assert_eq!(names, ["lo"]);
}

/// Test identity and scratch space are fixed. Client credentials must stay outside.
#[test]
fn isolated_environment() {
    assert_eq!(env::var("USER").unwrap(), "sandbox");
    assert_eq!(env::var("TMPDIR").unwrap(), "/tmp");
    for key in ["SSH_AUTH_SOCK", "GITHUB_TOKEN", "RUSTFLAGS", "BASH_ENV"] {
        assert!(env::var_os(key).is_none(), "{key}");
    }
}
