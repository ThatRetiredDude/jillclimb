//! Internal state of synchronous iterator helpers at a yield boundary.
#![no_std]
#![forbid(unsafe_code)]

use policy::Host;
use snapshot::{Decoder, Encoder, Reader, SnapshotError, Writer};
use value::ObjectId;

const LAST_COUNTER: f64 = 9_007_199_254_740_992.0;

/// The active native frame takes the cursor from the helper and leaves
/// an executing marker until it yields or completes. A completed helper
/// retains no user objects.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum State {
    Suspended(Cursor),
    Executing,
    Completed,
}

impl State {
    /// The source, its captured next and the callback predate the
    /// helper. A flattened inner iterator may have been created later.
    /// The predicate checks an object handle and returns its callability.
    pub fn valid<E>(
        self,
        owner: u32,
        callable: impl Fn(ObjectId) -> Result<bool, E>,
    ) -> Result<bool, E> {
        let cursor = match self {
            Self::Executing => return Ok(false),
            Self::Completed => return Ok(true),
            Self::Suspended(cursor) => cursor,
        };
        if !cursor.valid() || cursor.iterator.index() >= owner {
            return Ok(false);
        }
        callable(cursor.iterator)?;
        if let Some(next) = cursor.next {
            if next.index() >= owner || (!callable(next)? && cursor.yielded) {
                return Ok(false);
            }
        } else if cursor.yielded {
            return Ok(false);
        }
        let callback = match cursor.operation {
            Operation::Map(f) | Operation::Filter(f) | Operation::FlatMap(f) => f,
            Operation::Inner {
                mapper,
                iterator,
                next,
            } => {
                callable(iterator)?;
                if !callable(next)? {
                    return Ok(false);
                }
                mapper
            }
            Operation::Take | Operation::Drop => return Ok(true),
        };
        Ok(callback.index() < owner && callable(callback)?)
    }

    pub fn write<H, W>(
        self,
        out: &mut Encoder<'_, H, W>,
    ) -> Result<(), SnapshotError<H::Error, W::Error>>
    where
        H: Host,
        W: Writer,
    {
        let cursor = match self {
            Self::Executing => return Err(SnapshotError::Invalid),
            Self::Completed => return out.u8(0),
            Self::Suspended(cursor) => cursor,
        };
        out.u8(if cursor.yielded { 2 } else { 1 })?;
        out.u32(cursor.iterator.index())?;
        out.flag(cursor.next.is_some())?;
        if let Some(next) = cursor.next {
            out.u32(next.index())?;
        }
        out.u64(cursor.count.to_bits())?;
        match cursor.operation {
            Operation::Take => out.u8(0),
            Operation::Drop => out.u8(1),
            Operation::Map(f) => {
                out.u8(2)?;
                out.u32(f.index())
            }
            Operation::Filter(f) => {
                out.u8(3)?;
                out.u32(f.index())
            }
            Operation::FlatMap(f) => {
                out.u8(4)?;
                out.u32(f.index())
            }
            Operation::Inner {
                mapper,
                iterator,
                next,
            } => {
                out.u8(5)?;
                out.u32(mapper.index())?;
                out.u32(iterator.index())?;
                out.u32(next.index())
            }
        }
    }

    /// References remain untrusted until checked against the restored heap.
    pub fn read<H, R>(
        input: &mut Decoder<'_, H, R>,
    ) -> Result<Self, SnapshotError<H::Error, R::Error>>
    where
        H: Host,
        R: Reader,
    {
        let yielded = match input.u8()? {
            0 => return Ok(Self::Completed),
            1 => false,
            2 => true,
            _ => return Err(SnapshotError::Invalid),
        };
        let iterator = ObjectId::new(input.u32()?);
        let next = if input.flag()? {
            Some(ObjectId::new(input.u32()?))
        } else {
            None
        };
        let count = f64::from_bits(input.u64()?);
        let operation = match input.u8()? {
            0 => Operation::Take,
            1 => Operation::Drop,
            2 => Operation::Map(ObjectId::new(input.u32()?)),
            3 => Operation::Filter(ObjectId::new(input.u32()?)),
            4 => Operation::FlatMap(ObjectId::new(input.u32()?)),
            5 => Operation::Inner {
                mapper: ObjectId::new(input.u32()?),
                iterator: ObjectId::new(input.u32()?),
                next: ObjectId::new(input.u32()?),
            },
            _ => return Err(SnapshotError::Invalid),
        };
        let cursor = Cursor {
            iterator,
            next,
            count,
            operation,
            yielded,
        };
        if !cursor.valid() {
            return Err(SnapshotError::Invalid);
        }
        Ok(Self::Suspended(cursor))
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Cursor {
    pub iterator: ObjectId,
    pub next: Option<ObjectId>,
    pub operation: Operation,
    /// Next callback index or remaining take/drop count.
    pub count: f64,
    pub yielded: bool,
}

impl Cursor {
    fn valid(self) -> bool {
        let n = self.count;
        if n.is_sign_negative() || n.is_nan() || (n.is_finite() && n % 1.0 != 0.0) {
            return false;
        }
        let callback_count = if self.yielded {
            n > 0.0 && n <= LAST_COUNTER
        } else {
            n == 0.0
        };
        match self.operation {
            Operation::Take => {
                let bound = if self.yielded {
                    LAST_COUNTER - 1.0
                } else {
                    LAST_COUNTER
                };
                n < bound || n.is_infinite()
            }
            Operation::Drop => {
                if self.yielded {
                    n == 0.0
                } else {
                    n < LAST_COUNTER || n.is_infinite()
                }
            }
            Operation::Map(_) | Operation::Filter(_) => callback_count,
            Operation::FlatMap(_) => !self.yielded && callback_count,
            Operation::Inner { .. } => self.yielded && callback_count,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Operation {
    Take,
    Drop,
    Map(ObjectId),
    Filter(ObjectId),
    FlatMap(ObjectId),
    /// A live `flatMap` result has already invoked this inner next.
    Inner {
        mapper: ObjectId,
        iterator: ObjectId,
        next: ObjectId,
    },
}
