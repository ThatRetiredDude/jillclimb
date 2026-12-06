//! Test-only peer for ordered transport and incomplete stream controls.
#![forbid(unsafe_code)]

use std::env;
use std::error::Error;
use std::fs;
use std::io::{self, BufRead, Read, Write};
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

fn main() -> Result<(), Box<dyn Error>> {
    let mut args = env::args().skip(1);
    assert_eq!(args.next().as_deref(), Some("--conformance"));
    let (mut ordinal, stride) = match (args.next(), args.next()) {
        (None, None) => (1, 1),
        (Some(first), Some(stride)) => (first.parse::<usize>()?, stride.parse::<usize>()?),
        _ => return Err("invalid ordinal".into()),
    };
    let marker = Path::new(&env::var("TEST_TMPDIR")?).join("second-replied");
    let mut input = io::stdin().lock();
    let mut output = io::stdout().lock();
    let mut frame = [0; 32];
    while !input.fill_buf()?.is_empty() {
        let mut size = [0; 4];
        input.read_exact(&mut size)?;
        let len = usize::try_from(u32::from_le_bytes(size))?;
        let bytes = frame.get_mut(..len).ok_or("oversized test frame")?;
        input.read_exact(bytes)?;
        let mode = bytes.strip_suffix(b" 3 0\n\0\xff\n").ok_or("bad framing")?;
        match mode {
            b"ordered" if stride != 1 && ordinal == 1 => {
                let start = Instant::now();
                while !marker.try_exists()? {
                    if start.elapsed() > Duration::from_secs(5) {
                        return Err("second reply blocked by first".into());
                    }
                    thread::sleep(Duration::from_millis(1));
                }
            }
            b"silent" => return Ok(()),
            b"malformed" => {
                writeln!(output, "invalid")?;
                return Ok(());
            }
            _ => {}
        }
        writeln!(output, "ok {ordinal}")?;
        output.flush()?;
        match mode {
            b"ordered" if stride != 1 && ordinal == 2 => fs::write(&marker, [])?,
            b"extra" => writeln!(output, "ok")?,
            b"nonzero" => return Err("intentional nonzero exit".into()),
            _ => {}
        }
        ordinal += stride;
    }
    Ok(())
}
