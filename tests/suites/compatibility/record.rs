//! Record every corpus entry with this checkout's writer. Never replace history.
#![forbid(unsafe_code)]

use std::env;
use std::fs::{self, File};
use std::io::{ErrorKind, Write};
use std::path::PathBuf;

use jillclimb_compatibility::record;

fn main() {
    let dir = PathBuf::from(env::args_os().nth(1).expect("pass a fixture directory"));
    record(|name, bytes| {
        let path = dir.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        match File::create_new(&path) {
            Ok(mut file) => {
                file.write_all(bytes).unwrap();
                println!("Recorded {}", path.display());
            }
            Err(error) if error.kind() == ErrorKind::AlreadyExists => {
                println!("Keeping {}", path.display());
            }
            Err(error) => panic!("{}: {error}", path.display()),
        }
    });
}
