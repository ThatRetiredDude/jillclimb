//! Read phase totals from the pinned Callgrind without summing inclusive call costs.
#![forbid(unsafe_code)]

use std::fs::File;
use std::io::{self, BufRead, BufReader, ErrorKind};
use std::path::Path;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Phase {
    Compile,
    Execute,
    Wasm,
    Json,
    ModuleCompile,
    ModuleExecute,
}

impl Phase {
    pub const fn name(self) -> &'static str {
        match self {
            Self::Compile | Self::ModuleCompile => "compile",
            Self::Execute | Self::Wasm | Self::Json | Self::ModuleExecute => "execute",
        }
    }

    pub const fn part(self) -> u8 {
        match self {
            Self::Compile | Self::ModuleCompile | Self::Json => 1,
            Self::Execute | Self::Wasm | Self::ModuleExecute => 2,
        }
    }

    pub const fn symbol(self) -> &'static str {
        match self {
            Self::Compile => "jillclimb_benchmarks::profile_compile",
            Self::Execute => "jillclimb_benchmarks::profile_execute",
            Self::Wasm => "jillclimb_benchmarks::profile_execute_wasm",
            Self::Json => "jillclimb_workload::profile_json",
            Self::ModuleCompile => "jillclimb_workload::profile_compile",
            Self::ModuleExecute => "jillclimb_workload::profile_execute",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Mode {
    Instructions,
    /// Ge counts architecture-specific events such as locked x86 instructions.
    /// It measures neither contention nor elapsed time.
    Bus,
    Simulate,
}

impl Mode {
    pub const fn events(self) -> &'static [&'static str] {
        match self {
            Self::Instructions => &["Ir"],
            Self::Bus => &["Ir", "Ge"],
            Self::Simulate => &[
                "Ir", "Dr", "Dw", "I1mr", "D1mr", "D1mw", "ILmr", "DLmr", "DLmw", "Bc", "Bcm",
                "Bi", "Bim",
            ],
        }
    }

    /// Require a complete dump of exactly one phase, in the requested event order.
    pub fn read(self, phase: Phase, path: &Path) -> io::Result<Vec<u64>> {
        const KEYS: [&str; 5] = ["part:", "desc: Trigger:", "events:", "summary:", "totals:"];
        let mut fields = Vec::new();
        let mut input = BufReader::new(File::open(path)?);
        let mut line = String::new();
        while input.read_line(&mut line)? > 0 {
            for key in KEYS {
                if let Some(value) = line.strip_prefix(key) {
                    if KEYS.get(fields.len()) != Some(&key) {
                        return Err(invalid("unexpected Callgrind field"));
                    }
                    fields.push(value.trim().to_owned());
                    break;
                }
            }
            line.clear();
        }
        let [part, trigger, events, summary, totals] = fields.as_slice() else {
            return Err(invalid("incomplete Callgrind dump"));
        };
        if part.parse::<u8>() != Ok(phase.part())
            || trigger.strip_prefix("--dump-after=") != Some(phase.symbol())
        {
            return Err(invalid("wrong Callgrind phase"));
        }
        if !events
            .split_ascii_whitespace()
            .eq(self.events().iter().copied())
        {
            return Err(invalid("wrong Callgrind events"));
        }
        if summary != totals {
            return Err(invalid("Callgrind totals disagree with summary"));
        }
        let mut values = Vec::new();
        for count in totals.split_ascii_whitespace() {
            values.push(
                count
                    .parse()
                    .map_err(|_| invalid("invalid Callgrind count"))?,
            );
        }
        if values.is_empty() || values[0] == 0 || values.len() > self.events().len() {
            return Err(invalid("empty or invalid Callgrind totals"));
        }
        // Callgrind elides zero-valued counters at the end of the row.
        values.resize(self.events().len(), 0);
        Ok(values)
    }
}

fn invalid(reason: &str) -> io::Error {
    io::Error::new(ErrorKind::InvalidData, reason)
}
