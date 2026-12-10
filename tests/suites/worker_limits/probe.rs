#![forbid(unsafe_code)]

use std::{env, fs, io, process};

use jillclimb_worker_limits::Workers;

fn main() -> io::Result<()> {
    match env::args().nth(1).as_deref() {
        Some("refuse") => {
            let bound = env::args().nth(2).unwrap().parse::<usize>().unwrap();
            let limits = fs::read_to_string("/proc/self/limits")?;
            let text = limits.split_whitespace().collect::<Vec<_>>().join(" ");
            assert!(text.contains(&format!("Max address space {bound} {bound} bytes")));
            assert!(text.contains("Max core file size 0 0 bytes"));
            let mut storage = Vec::<u8>::new();
            storage.try_reserve_exact(bound).unwrap_err();
            storage.try_reserve_exact(1024).unwrap();
            println!("{}", process::id());
        }
        Some("plan") => {
            let workers = Workers::new(4)?;
            println!("{} {}", workers.count(), workers.bytes());
        }
        Some("invalid") => {
            Workers::new(4).unwrap_err();
        }
        _ => panic!("missing probe mode"),
    }
    Ok(())
}
