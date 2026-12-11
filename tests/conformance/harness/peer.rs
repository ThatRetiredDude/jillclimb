//! Test-only peer for ordered transport and incomplete stream controls.
#![forbid(unsafe_code)]

use std::env;
use std::error::Error;
use std::fs;
use std::io::{self, BufRead, Read, Write};
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

use jillclimb_harness::{Dispute, Ordered, Requirement};

fn main() -> Result<(), Box<dyn Error>> {
    let mut args = env::args().skip(1);
    match args.next().as_deref() {
        Some("--probe-shard") => {
            let total = args.next().ok_or("missing shard count")?.parse()?;
            return probe(total, args.next().as_deref());
        }
        Some("--conformance-worker") => {}
        _ => return Err("unknown peer mode".into()),
    }
    let (mut ordinal, stride) = match (args.next(), args.next()) {
        (None, None) => (1, 1),
        (Some(first), Some(stride)) => (first.parse::<usize>()?, stride.parse::<usize>()?),
        _ => return Err("invalid ordinal".into()),
    };
    if let Some(completed) = args.next() {
        ordinal += completed.parse::<usize>()? * stride;
    }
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
        if mode == b"unassociated" {
            std::process::exit(101);
        }
        let receipt = if mode == b"wrong-lane" { 0 } else { ordinal };
        output.write_all(&u64::try_from(receipt)?.to_le_bytes())?;
        output.flush()?;
        match mode {
            b"crash" | b"wrong-lane" => std::process::exit(101),
            b"partial-crash" => {
                write!(output, "throw TypeError")?;
                output.flush()?;
                std::process::exit(101);
            }
            b"storage" => {
                writeln!(output, "host-resource")?;
                output.flush()?;
                if !input.fill_buf()?.is_empty() {
                    return Err("resource failure did not retire this worker".into());
                }
                return Ok(());
            }
            b"ordered" if stride != 1 && ordinal == 1 => {
                let start = Instant::now();
                while !marker.try_exists()? {
                    if start.elapsed() > Duration::from_secs(5) {
                        return Err("second reply blocked by first".into());
                    }
                    thread::sleep(Duration::from_millis(1));
                }
            }
            b"stalled" | b"late" | b"late-invalid" | b"late-error" => {
                if !input.fill_buf()?.is_empty() {
                    return Err("replayed stalled request".into());
                }
                match mode {
                    b"late" => writeln!(output, "ok {ordinal}")?,
                    b"late-invalid" => writeln!(output, "invalid")?,
                    b"late-error" => return Err("intentional nonzero exit".into()),
                    _ => {}
                }
                return Ok(());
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
            b"verified" => match ordinal {
                1 => writeln!(output, "verified throw Test262Error")?,
                5 => writeln!(output, "verified single unhandled rejection")?,
                9 => writeln!(output, "verified multiple unhandled rejections")?,
                _ => writeln!(output, "verified failure")?,
            },
            b"throw" => writeln!(output, "throw TypeError")?,
            b"timeout" => writeln!(output, "timeout")?,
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
    if control == Some("paired") {
        return paired();
    }
    let disputed: Option<&[&str]> = match control {
        Some("disputes") => Some(&["1", "9", "21", "25"]),
        Some("stale-dispute") => Some(&["absent"]),
        Some("duplicate-dispute") => Some(&["1", "1"]),
        _ => None,
    };
    let mut suite = if let Some(cases) = disputed {
        Ordered::sharded_with_disputes(
            total,
            &[Dispute {
                reference: "control",
                cases,
            }],
        )?
    } else {
        Ordered::sharded(total)?
    };
    let count = if control == Some("tiny") {
        1
    } else {
        usize::from(total) * 8 + 1
    };
    for ordinal in 1..=count {
        if ordinal == count && control == Some("skipped") {
            continue;
        }
        if matches!(control, Some("witness" | "invalid-witness"))
            && (matches!(ordinal, 1 | 5 | 9)
                || (ordinal == 13 && control == Some("invalid-witness")))
        {
            suite.submit("verified", &[b"\0\xff\n", b""], ordinal.to_string(), "ok")?;
            continue;
        }
        if matches!(control, Some("prerequisites" | "disputes")) {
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
                Requirement::Required,
            )?;
            continue;
        }
        if matches!(control, Some("proposals" | "broken-proposal")) && matches!(ordinal, 1 | 5) {
            let mode = if ordinal == 1 && control == Some("broken-proposal") {
                "storage"
            } else {
                "ordinary"
            };
            suite.submit_checked(
                mode,
                &[b"\0\xff\n", b""],
                ordinal.to_string(),
                "ok 5",
                None,
                Requirement::Proposal,
            )?;
            continue;
        }
        if ordinal == 1 && control == Some("timeout") {
            // Even a peer's exact timeout reply cannot be a passing match.
            suite.submit(
                "timeout",
                &[b"\0\xff\n", b""],
                ordinal.to_string(),
                "timeout",
            )?;
            continue;
        }
        if control == Some("interruptions") {
            let interrupt = match ordinal {
                1 => Some(("crash", "throw TypeError")),
                5 => Some(("storage", "host-resource")),
                9 => Some(("crash", "crash")),
                13 => Some(("throw", "throw TypeError")),
                _ => None,
            };
            if let Some((mode, expected)) = interrupt {
                suite.submit(mode, &[b"\0\xff\n", b""], ordinal.to_string(), expected)?;
                continue;
            }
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

// Give the second parse a good result even after a failed first parse.
fn paired() -> jillclimb_harness::Result<()> {
    let mut suite = jillclimb_harness::Suite::start()?;
    let parts: &[&[u8]] = &[b"\0\xff\n", b""];
    for id in 1..=9 {
        let mode = match id {
            1 => "storage",
            2 => "crash",
            3 => "timeout",
            _ => "ordinary",
        };
        let a = suite.request(mode, parts)?;
        let b = suite.request("ordinary", parts)?;
        suite.record(&id.to_string(), true, &format!("{a} | {b}"))?;
    }
    suite.finish()
}
