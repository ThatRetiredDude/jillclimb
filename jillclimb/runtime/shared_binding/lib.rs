//! Host-local shared memory identity and typed attachment failures.
#![no_std]

use core::convert::Infallible;
use core::error::Error;
use core::fmt;

/// An explicit host-local authority. Never store the key in guest data.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct SharedId(u64);

impl SharedId {
    pub const fn new(key: u64) -> Self {
        Self(key)
    }

    pub const fn index(self) -> u64 {
        self.0
    }
}

/// When embedded in a terminal interpreter fault only the binding reasons
/// remain. Keep the underlying storage, limit and host errors at their source.
#[derive(Debug, Eq, PartialEq)]
pub enum BindingError<F = Infallible> {
    Busy,
    WrongKind,
    Incompatible,
    AlreadyBound,
    PendingWait,
    WrongArgument,
    Fault(F),
}

impl<F> BindingError<F> {
    /// Separate a rejection owned here from a fault that must pass through.
    pub fn reason(self) -> Result<BindingError, F> {
        self.split()
    }

    /// Adapt the fault payload at a host boundary. A binding rejection
    /// keeps its reason without calling the adapter.
    pub fn map_fault<G>(self, map: impl FnOnce(F) -> G) -> BindingError<G> {
        match self.split() {
            Ok(reason) => reason,
            Err(fault) => BindingError::Fault(map(fault)),
        }
    }

    fn split<G>(self) -> Result<BindingError<G>, F> {
        Ok(match self {
            Self::Busy => BindingError::Busy,
            Self::WrongKind => BindingError::WrongKind,
            Self::Incompatible => BindingError::Incompatible,
            Self::AlreadyBound => BindingError::AlreadyBound,
            Self::PendingWait => BindingError::PendingWait,
            Self::WrongArgument => BindingError::WrongArgument,
            Self::Fault(fault) => return Err(fault),
        })
    }
}

impl<F> From<F> for BindingError<F> {
    fn from(error: F) -> Self {
        Self::Fault(error)
    }
}

impl<F> fmt::Display for BindingError<F> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Busy => "realm is busy",
            Self::WrongKind => "expected a shared array buffer",
            Self::Incompatible => "incompatible shared memory shape",
            Self::AlreadyBound => "shared memory already bound",
            Self::PendingWait => "buffer has a pending atomic wait",
            Self::WrongArgument => "shared memory request does not match the argument",
            Self::Fault(_) => "shared memory binding failed",
        })
    }
}

impl<F: Error + 'static> Error for BindingError<F> {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Fault(error) => Some(error),
            Self::Busy
            | Self::WrongKind
            | Self::Incompatible
            | Self::AlreadyBound
            | Self::PendingWait
            | Self::WrongArgument => None,
        }
    }
}
