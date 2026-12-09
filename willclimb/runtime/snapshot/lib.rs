//! Versioned logical records. The host chooses their on-disk representation.
#![no_std]
#![forbid(unsafe_code)]

use climb_credit::{Limit, Policy, Resource};
use willclimb_task::{Error, Host, List, Task, add};
use willclimb_value::{Extern, Value};

pub const SNAPSHOT_VERSION: u32 = 2;

/// Synchronous codecs operate on memory only. The embedder bounds encoded
/// size and work, performs I/O separately and discards incomplete streams.
pub trait SnapshotWriter {
    fn write(&mut self, record: Record<'_>) -> Result<(), Error>;
}
pub trait SnapshotReader: Send {
    fn read(&mut self) -> Result<Option<Record<'_>>, Error>;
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
    pub fn put(&mut self, r: Record<'_>) -> Result<(), Error> {
        if self.host.cancelled() {
            return Err(Error::Cancelled);
        }
        self.checkpoint.bytes = add(self.checkpoint.bytes, r.width()?)?;
        if self.checkpoint.policy.limit(Resource::SnapshotBytes)
            < Limit::Finite(self.checkpoint.bytes)
        {
            return Err(Error::Limit(Resource::SnapshotBytes));
        }
        self.writer.write(r)
    }
    pub fn count(&mut self, n: usize) -> Result<(), Error> {
        self.put(Record::Count(n))
    }
    pub fn values(&mut self, v: &[Value]) -> Result<(), Error> {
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
    fn take(&mut self) -> Result<Record<'_>, Error> {
        if self.host.cancelled() {
            return Err(Error::Cancelled);
        }
        let r = self.reader.read()?.ok_or(Error::SnapshotIdentity)?;
        self.left = self
            .left
            .checked_sub(r.width()?)
            .ok_or(Error::SnapshotIdentity)?;
        Ok(r)
    }
    pub fn count(&mut self) -> Result<usize, Error> {
        if let Record::Count(n) = self.take()? {
            Ok(n)
        } else {
            Err(Error::SnapshotIdentity)
        }
    }
    pub fn value(&mut self) -> Result<Value, Error> {
        if let Record::Value(v) = self.take()? {
            Ok(v)
        } else {
            Err(Error::SnapshotIdentity)
        }
    }
    pub fn binding(&mut self) -> Result<Extern, Error> {
        if let Record::Binding(e) = self.take()? {
            Ok(e)
        } else {
            Err(Error::SnapshotIdentity)
        }
    }
    pub fn bytes(&mut self) -> Result<&[u8], Error> {
        if let Record::Bytes(b) = self.take()? {
            Ok(b)
        } else {
            Err(Error::SnapshotIdentity)
        }
    }
    pub fn values(&mut self, list: &mut List<H, Value>, n: usize) -> Result<(), Error> {
        for _ in 0..n {
            list.put(self.value()?)?;
        }
        Ok(())
    }
    pub fn end(&mut self) -> Result<(), Error> {
        if self.left != 0 || self.reader.read()?.is_some() {
            return Err(Error::SnapshotIdentity);
        }
        Ok(())
    }
}
