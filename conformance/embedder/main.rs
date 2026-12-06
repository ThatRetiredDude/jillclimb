#![forbid(unsafe_code)]

use std::convert::Infallible;
use std::env;
use std::io::{self, BufRead, Read, Write};

use jillclimb::Runtime;

/// The greeting needs no guest storage. Keep transport buffers host-side.
struct NoStorage;

impl Runtime for NoStorage {
    type BytecodeBuffer = [u8; 0];
    type JsObject = Infallible;
    type AllocationError = io::Error;

    async fn bytecode_buffer(&self, _bytes: usize) -> io::Result<Self::BytecodeBuffer> {
        Err(io::ErrorKind::OutOfMemory.into())
    }

    async fn allocate_js_object(&self) -> io::Result<Self::JsObject> {
        Err(io::ErrorKind::OutOfMemory.into())
    }
}

fn main() -> io::Result<()> {
    let mut args = env::args_os().skip(1);
    match args.next() {
        None => println!("{}", jillclimb::run(&NoStorage, &[])),
        Some(arg) if arg == "--conformance" && args.next().is_none() => run_cases()?,
        Some(_) => return Err(io::Error::other("usage: embedder [--conformance]")),
    }
    Ok(())
}

/// Each request is a little-endian u32 byte count followed by an opaque payload.
fn run_cases() -> io::Result<()> {
    let mut input = io::stdin().lock();
    let mut output = io::stdout().lock();
    let mut payload = Vec::new();
    while !input.fill_buf()?.is_empty() {
        let mut header = [0; 4];
        input.read_exact(&mut header)?;
        let size = usize::try_from(u32::from_le_bytes(header)).map_err(io::Error::other)?;
        if size > 64 * 1024 * 1024 {
            return Err(io::Error::other("oversized request"));
        }
        payload.clear();
        payload.try_reserve(size).map_err(io::Error::other)?;
        payload.resize(size, 0);
        input.read_exact(&mut payload)?;
        writeln!(output, "{}", jillclimb::run(&NoStorage, &payload))?;
        output.flush()?;
    }
    Ok(())
}
