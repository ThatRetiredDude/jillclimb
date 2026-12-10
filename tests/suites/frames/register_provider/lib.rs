//! A register provider with no dependency on guest frames or runtime services.
#![forbid(unsafe_code)]

use std::collections::TryReserveError;
use std::error::Error;
use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

use jillclimb_registers::RegisterHost;
use jillclimb_value::Value;

#[derive(Default)]
pub struct Registers {
    denied: AtomicBool,
}

impl Registers {
    pub fn deny(&self, denied: bool) {
        self.denied.store(denied, Relaxed);
    }
}

impl RegisterHost for Registers {
    type Registers = Vec<Value>;
    type Error = Failure;

    async fn registers(&self, n: usize) -> Result<Self::Registers, Self::Error> {
        if self.denied.load(Relaxed) {
            return Err(Failure::RegistersDenied);
        }
        let mut slots = Vec::new();
        slots.try_reserve_exact(n)?;
        slots.resize(n, Value::Undefined);
        Ok(slots)
    }
}

#[derive(Debug)]
pub enum Failure {
    Storage(TryReserveError),
    RegistersDenied,
}

impl From<TryReserveError> for Failure {
    fn from(error: TryReserveError) -> Self {
        Self::Storage(error)
    }
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Storage(_) => "storage refused",
            Self::RegistersDenied => "registers denied",
        })
    }
}

impl Error for Failure {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Storage(cause) => Some(cause),
            Self::RegistersDenied => None,
        }
    }
}
