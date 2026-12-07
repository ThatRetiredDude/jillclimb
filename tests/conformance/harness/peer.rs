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
    match args.next().as_deref() {
        Some("--probe-shard") => {
            let total = args.next().ok_or("missing shard count")?.parse()?;
            return probe(total, args.next().as_deref());
        }
        Some("--conformance") => {}
        _ => return Err("unknown peer mode".into()),
    }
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
                output.flush()?;
                if !input.fill_buf()?.is_empty() {
                    return Err("unexpected request after malformed reply".into());
                }
                fs::write(marker.with_file_name("malformed-eof"), [])?;
                return Ok(());
            }
            _ => {}
        }
        match mode {
            b"success" => writeln!(output, "ok")?,
            b"throw" => writeln!(output, "throw TypeError")?,
            b"parse" => writeln!(output, "parse SyntaxError")?,
            b"link" => writeln!(output, "resolution SyntaxError")?,
            _ => writeln!(output, "ok {ordinal}")?,
        }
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

// Run in a child so the test can supply each shard environment without
// changing the environment or output directory of the parent test.
fn probe(total: u8, control: Option<&str>) -> jillclimb_harness::Result<()> {
    let mut suite = jillclimb_harness::Ordered::sharded(total)?;
    let count = if control == Some("tiny") {
        1
    } else {
        usize::from(total) * 8 + 1
    };
    for ordinal in 1..=count {
        if ordinal == count && control == Some("skipped") {
            continue;
        }
        if control == Some("prerequisites") {
            let (mode, expected, missing) = match ordinal {
                1 => ("success", "ok", Some("Missing")),
                5 => ("throw", "throw TypeError", Some("First,Second")),
                9 => ("parse", "parse SyntaxError", Some("Missing")),
                13 => ("link", "resolution SyntaxError", Some("Missing")),
                17 => ("throw", "throw TypeError", None),
                21 => ("throw", "throw RangeError", Some("Missing")),
                _ => ("success", "ok", None),
            };
            suite.submit_checked(
                mode,
                &[b"\0\xff\n", b""],
                ordinal.to_string(),
                expected,
                missing,
            )?;
            continue;
        }
        let id = if ordinal == 2 && control == Some("duplicate") {
            1
        } else {
            ordinal
        };
        let mode = if ordinal == 17 && control == Some("silent") {
            "silent"
        } else {
            "ordinary"
        };
        let expected = if control == Some("failure") && ordinal == 1 {
            "throw Error".to_owned()
        } else {
            format!("ok {ordinal}")
        };
        suite.submit(mode, &[b"\0\xff\n", b""], id.to_string(), &expected)?;
    }
    suite.finish()
}
