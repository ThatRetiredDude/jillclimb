//! One workload in an otherwise idle process, without a libtest worker thread.
#![forbid(unsafe_code)]

fn main() -> Result<(), String> {
    let source = std::fs::read_to_string("source.js").map_err(|e| e.to_string())?;
    let (fuel, live_bytes) = jillclimb_benchmarks::profile(&source)?;
    println!("{fuel} {live_bytes}");
    Ok(())
}
