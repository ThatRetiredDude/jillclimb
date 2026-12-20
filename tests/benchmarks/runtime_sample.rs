//! One synthetic workload per process, also used by Callgrind. A fresh realm
//! and its trusted observer are ready before either measured phase. The
//! counters cover execution only. Fuel excludes setup, while live bytes are
//! total outstanding realm reservations immediately after parse or job drain.
#![forbid(unsafe_code)]

use std::error::Error;
use std::time::Instant;

use jillclimb_workload::{Embedding, Module, profile_compile, profile_execute, profile_json};

struct Measurement {
    compile_ns: Option<u128>,
    execute_ns: Option<u128>,
    fuel: usize,
    live: usize,
}

fn main() -> Result<(), Box<dyn Error>> {
    let mut args = std::env::args().skip(1);
    let kind = args.next().ok_or("missing sample kind")?;
    // The profiler supplies a fixed local path, no clock and no case ID.
    let path = args.next();
    let bytes = std::fs::read(path.as_deref().unwrap_or("source.js"))?;
    let timed = path.is_some();
    let sample = match kind.as_str() {
        "json" => json(&bytes, timed)?,
        "module" => module(std::str::from_utf8(&bytes)?, timed)?,
        _ => return Err("unknown sample kind".into()),
    };
    if let Some(elapsed) = sample.execute_ns {
        let compile = sample
            .compile_ns
            .map_or_else(|| "-".into(), |ns| ns.to_string());
        print!("{compile} {elapsed} ");
    }
    println!("{} {}", sample.fuel, sample.live);
    Ok(())
}

fn json(bytes: &[u8], timed: bool) -> Result<Measurement, Box<dyn Error>> {
    let embedding = Embedding::json()?;
    let state = embedding.prepare()?;

    let start = timed.then(Instant::now);
    let value = profile_json(&state, bytes)?;
    let execute_ns = start.map(|s| s.elapsed().as_nanos());
    let (fuel, live) = state.usage()?;
    state.check_json(bytes, value)?;
    Ok(Measurement {
        compile_ns: None,
        execute_ns,
        fuel,
        live,
    })
}

fn module(data: &str, timed: bool) -> Result<Measurement, Box<dyn Error>> {
    let module = Module::new(data)?;
    let state = module.embedding.prepare()?;

    let start = timed.then(Instant::now);
    let program = profile_compile(&module)?;
    let compile_ns = start.map(|s| s.elapsed().as_nanos());
    let start = timed.then(Instant::now);
    let result = profile_execute(&state, &program)?;
    let execute_ns = start.map(|s| s.elapsed().as_nanos());
    let (fuel, live) = state.usage()?;
    state.check_module(&module, result)?;
    Ok(Measurement {
        compile_ns,
        execute_ns,
        fuel,
        live,
    })
}
