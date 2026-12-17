//! Versioned logical records. The host chooses their on-disk representation.
#![no_std]
#![forbid(unsafe_code)]

use climb_credit::Policy;
use willclimb_task::{Error, Host, List, Task, add};
use willclimb_value::{Extern, Value};

pub const SNAPSHOT_VERSION: u32 = 5;

/// Synchronous codecs operate on memory only. The embedder bounds encoded
/// size and work, performs I/O separately and discards incomplete streams.
pub trait SnapshotWriter {
    fn write(&mut self, record: Record<'_>) -> Result<(), SnapshotError>;
}
pub trait SnapshotReader: Send {
    fn read(&mut self) -> Result<Option<Record<'_>>, SnapshotError>;
}

/// Only store and bridge snapshot operations and their codecs can reject
/// a version or a record that disagrees with the checkpoint.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SnapshotError {
    Version,
    Identity,
    /// The original error, including cancellation, host denial or quota failure.
    Runtime(Error),
}
impl From<Error> for SnapshotError {
    fn from(error: Error) -> Self {
        Self::Runtime(error)
    }
}

/// Trusted state. Authenticate the checkpoint and its associated stream
/// together, and prevent rollback if reusing credit could confer authority.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Checkpoint {
    pub version: u32,
    pub policy: Policy,
    pub fuel: usize,
    pub memory: usize,
    pub bytes: usize,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Record<'a> {
    Count(usize),
    Value(Value),
    Bytes(&'a [u8]),
    Binding(Extern),
}
impl Record<'_> {
    pub fn width(&self) -> Result<usize, Error> {
        match self {
            Self::Count(_) => Ok(8),
            Self::Value(_) => Ok(17),
            Self::Bytes(b) => add(8, b.len()),
            Self::Binding(_) => Ok(9),
        }
    }
}

pub struct Output<'a, H, W> {
    host: &'a H,
    writer: &'a mut W,
    pub checkpoint: Checkpoint,
}
impl<'a, H: Host, W: SnapshotWriter> Output<'a, H, W> {
    pub fn new(task: &Task<'a, H>, writer: &'a mut W) -> Self {
        Self {
            host: task.host,
            writer,
            checkpoint: Checkpoint {
                version: SNAPSHOT_VERSION,
                policy: task.policy.clone(),
                fuel: task.spent(),
                memory: task.live(),
                bytes: 0,
            },
        }
    }
    pub fn put(&mut self, r: Record<'_>) -> Result<(), SnapshotError> {
        if self.host.cancelled() {
            return Err(Error::Cancelled.into());
        }
        self.checkpoint.bytes = add(self.checkpoint.bytes, r.width()?)?;
        self.writer.write(r)
    }
    pub fn count(&mut self, n: usize) -> Result<(), SnapshotError> {
        self.put(Record::Count(n))
    }
    pub fn values(&mut self, v: &[Value]) -> Result<(), SnapshotError> {
        for value in v {
            self.put(Record::Value(*value))?;
        }
        Ok(())
    }
}

pub struct Input<'a, H, R> {
    host: &'a H,
    reader: &'a mut R,
    left: usize,
}
impl<'a, H: Host, R: SnapshotReader> Input<'a, H, R> {
    pub const fn new(host: &'a H, reader: &'a mut R, bytes: usize) -> Self {
        Self {
            host,
            reader,
            left: bytes,
        }
    }
    pub fn take(&mut self) -> Result<Record<'_>, SnapshotError> {
        if self.host.cancelled() {
            return Err(Error::Cancelled.into());
        }
        let r = self.reader.read()?.ok_or(SnapshotError::Identity)?;
        self.left = self
            .left
            .checked_sub(r.width()?)
            .ok_or(SnapshotError::Identity)?;
        Ok(r)
    }
    pub fn count(&mut self) -> Result<usize, SnapshotError> {
        if let Record::Count(n) = self.take()? {
            Ok(n)
        } else {
            Err(SnapshotError::Identity)
        }
    }
    pub fn value(&mut self) -> Result<Value, SnapshotError> {
        if let Record::Value(v) = self.take()? {
            Ok(v)
        } else {
            Err(SnapshotError::Identity)
        }
    }
    pub fn binding(&mut self) -> Result<Extern, SnapshotError> {
        if let Record::Binding(e) = self.take()? {
            Ok(e)
        } else {
            Err(SnapshotError::Identity)
        }
    }
    pub fn bytes(&mut self) -> Result<&[u8], SnapshotError> {
        if let Record::Bytes(b) = self.take()? {
            Ok(b)
        } else {
            Err(SnapshotError::Identity)
        }
    }
    pub fn values(&mut self, list: &mut List<H, Value>, n: usize) -> Result<(), SnapshotError> {
        for _ in 0..n {
            list.put(self.value()?)?;
        }
        Ok(())
    }
    pub fn end(&mut self) -> Result<(), SnapshotError> {
        if self.left != 0 || self.reader.read()?.is_some() {
            return Err(SnapshotError::Identity);
        }
        Ok(())
    }
}
