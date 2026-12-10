//! One workload in an otherwise idle process, without a libtest worker thread.
#![forbid(unsafe_code)]

fn main() -> Result<(), String> {
    let source = std::fs::read_to_string("source.js").map_err(|e| e.to_string())?;
    let count: usize = std::env::args()
        .nth(1)
        .ok_or("missing asset count")?
        .parse()
        .map_err(|_| "invalid asset count")?;
    let mut assets = Vec::new();
    for index in 0..count {
        assets.push(std::fs::read(format!("asset-{index}")).map_err(|e| e.to_string())?);
    }
    let (fuel, live_bytes) = jillclimb_benchmarks::profile(&source, &assets)?;
    println!("{fuel} {live_bytes}");
    Ok(())
}
