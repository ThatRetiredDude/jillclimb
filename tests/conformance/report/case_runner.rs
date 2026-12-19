//! Run individual Test262 requests, either once or via Bazel's JSON worker protocol.
#![forbid(unsafe_code)]

use std::env;
use std::error::Error;
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, BufWriter, Seek, SeekFrom, Write};
use std::os::unix::fs::FileExt;
use std::path::Path;

use jillclimb_case_worker::{Worker, valid_reply};
use jillclimb_worker_limits::WorkerLimits;
use serde_json::{Value, json};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

fn main() -> Result<()> {
    let args: Vec<_> = env::args().skip(1).collect();
    match args.as_slice() {
        [flag] if flag == "--persistent_worker" => serve(),
        [flag, out, list] if flag == "--collect" => collect(out, list),
        [list] => {
            let mut worker = None;
            run(&mut worker, &params(list)?.lines().collect::<Vec<_>>())?;
            worker.ok_or("no worker")?.finish()
        }
        _ => Err("expected a case request or --collect".into()),
    }
}

fn params(arg: &str) -> Result<String> {
    Ok(fs::read_to_string(
        arg.strip_prefix('@').ok_or("expected a parameter file")?,
    )?)
}

// Bazel owns concurrency. Each singleplex worker owns exactly one supervised
// interpreter; its stdin and stdout are distinct from the Bazel protocol.
fn serve() -> Result<()> {
    let mut worker: Option<Worker> = None;
    let mut stdout = io::stdout().lock();
    for line in io::stdin().lock().lines() {
        let request: Value = serde_json::from_str(&line?)?;
        let id = request["requestId"].as_u64().unwrap_or(0);
        let args = request["arguments"]
            .as_array()
            .ok_or("missing case arguments")?
            .iter()
            .map(|a| a.as_str().ok_or("invalid argument"))
            .collect::<std::result::Result<Vec<_>, _>>()?;
        let response = match run(&mut worker, &args) {
            Ok(()) => json!({"requestId":id,"exitCode":0}),
            Err(error) => {
                // A failed exchange must not leave a reply for the next action.
                worker = None;
                json!({"requestId":id,"exitCode":1,"output":error.to_string()})
            }
        };
        writeln!(stdout, "{response}")?;
        stdout.flush()?;
    }
    if let Some(worker) = worker {
        worker.finish()?;
    }
    Ok(())
}

fn run(slot: &mut Option<Worker>, args: &[&str]) -> Result<()> {
    let &[page, index, ordinal, output] = args else {
        return Err("expected page, index, ordinal and output".into());
    };
    let file = File::open(page)?;
    let mut offset = [0; 8];
    let index: u32 = index.parse()?;
    let mut input = BufReader::new(&file);
    input.seek(SeekFrom::End(-8 * (i64::from(index) + 1)))?;
    io::Read::read_exact(&mut input, &mut offset)?;
    input.seek(SeekFrom::Start(u64::from_le_bytes(offset)))?;
    let mut header = String::new();
    input.read_line(&mut header)?;
    let mut fields = header
        .strip_suffix('\n')
        .ok_or("truncated request")?
        .split(' ');
    if fields.next() != Some(ordinal) {
        return Err("request ordinal mismatch".into());
    }
    let mode = fields.next().ok_or("missing mode")?;
    let mut parts = Vec::new();
    for part in fields {
        let (start, len) = part.split_once(':').ok_or("invalid request part")?;
        let mut bytes = vec![0; len.parse()?];
        file.read_exact_at(&mut bytes, start.parse()?)?;
        parts.push(bytes);
    }
    let slices = parts.iter().map(Vec::as_slice).collect::<Vec<_>>();
    let worker = match slot {
        Some(worker) => worker,
        None => slot.insert(Worker::start(1, 1, Worker::TIMEOUT, WorkerLimits::new()?)?),
    };
    worker.send(mode, &slices)?;
    let reply = worker.receive()?;
    // Infrastructure failures are not cacheable test outcomes. Bazel can
    // still run independent cases under --keep_going.
    if matches!(reply.as_str(), "crash" | "host-resource" | "timeout") {
        return Err(format!("case {ordinal}: {reply}").into());
    }
    fs::write(output, format!("{ordinal}\t{reply}\n"))?;
    Ok(())
}

/// The result order depends on inventory position, not Bazel completion order.
fn collect(out: &str, list: &str) -> Result<()> {
    let paths = params(list)?;
    let mut replies = vec![None; paths.lines().count()];
    for path in paths.lines() {
        let text = fs::read_to_string(path)?;
        let (key, reply) = text
            .strip_suffix('\n')
            .and_then(|line| line.split_once('\t'))
            .ok_or("malformed observation")?;
        let slot = replies
            .get_mut(key.parse::<usize>()?)
            .ok_or("unknown observation")?;
        if !valid_reply(reply)
            || Path::new(path).file_name() != Some(key.as_ref())
            || slot.replace(text).is_some()
        {
            return Err("invalid, misplaced or duplicate observation".into());
        }
    }
    let mut output = BufWriter::new(File::create(out)?);
    for row in replies {
        output.write_all(row.ok_or("missing observation")?.as_bytes())?;
    }
    output.flush()?;
    Ok(())
}
