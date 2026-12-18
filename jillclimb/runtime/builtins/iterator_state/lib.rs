//! Internal state of synchronous iterator helpers at a yield boundary.
#![no_std]

use core::num::NonZeroU32;
use core::ops::Range;

use jillclimb_policy::Host;
use jillclimb_snapshot::{Decoder, Encoder, FieldError, Fields, Reader, SnapshotError, Writer};
use jillclimb_value::ObjectId;

const LAST_COUNTER: f64 = 9_007_199_254_740_992.0;

/// The active native frame takes the cursor from the helper and leaves
/// an executing marker until it yields or completes. A completed helper
/// retains no user objects.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum State {
    Suspended(Cursor),
    Buffered(Buffered),
    Executing,
    Completed,
}

impl State {
    /// The source, its captured next and the callback predate the
    /// helper. A flattened inner iterator and window history may be newer.
    /// Check object callability and private list lengths independently.
    pub fn valid<E>(
        self,
        owner: u32,
        callable: impl Fn(ObjectId) -> Result<bool, E>,
        check_block: impl FnMut(u32, u32, Range<u32>) -> Result<bool, E>,
    ) -> Result<bool, E> {
        let captured = |iterator: ObjectId, next: Option<ObjectId>, yielded: bool| {
            if iterator.index() >= owner {
                return Ok(false);
            }
            callable(iterator)?;
            if let Some(next) = next {
                Ok(next.index() < owner && (callable(next)? || !yielded))
            } else {
                Ok(!yielded)
            }
        };
        let cursor = match self {
            Self::Executing => return Ok(false),
            Self::Completed => return Ok(true),
            Self::Buffered(buffer) => {
                if !captured(buffer.iterator, buffer.next, buffer.yielded())? {
                    return Ok(false);
                }
                return buffer.valid(owner, check_block);
            }
            Self::Suspended(cursor) => cursor,
        };
        if !cursor.valid() || !captured(cursor.iterator, cursor.next, cursor.yielded)? {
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
            Self::Completed => return out.named_u8("iterator_state", 0),
            Self::Buffered(buffer) => {
                out.named_u8("iterator_state", 3)?;
                return buffer.write(out);
            }
            Self::Suspended(cursor) => cursor,
        };
        out.named_u8("iterator_state", if cursor.yielded { 2 } else { 1 })?;
        out.named_u32("iterator_id", cursor.iterator.index())?;
        out.named_flag("has_next", cursor.next.is_some())?;
        if let Some(next) = cursor.next {
            out.named_u32("next_id", next.index())?;
        }
        out.named_u64("count_bits", cursor.count.to_bits())?;
        match cursor.operation {
            Operation::Take => out.named_u8("operation", 0),
            Operation::Drop => out.named_u8("operation", 1),
            Operation::Map(f) => {
                out.named_u8("operation", 2)?;
                out.named_u32("mapper_id", f.index())
            }
            Operation::Filter(f) => {
                out.named_u8("operation", 3)?;
                out.named_u32("predicate_id", f.index())
            }
            Operation::FlatMap(f) => {
                out.named_u8("operation", 4)?;
                out.named_u32("mapper_id", f.index())
            }
            Operation::Inner {
                mapper,
                iterator,
                next,
            } => {
                out.named_u8("operation", 5)?;
                out.named_u32("mapper_id", mapper.index())?;
                out.named_u32("inner_iterator_id", iterator.index())?;
                out.named_u32("inner_next_id", next.index())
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
        input.fields(Self::read_fields)
    }

    fn read_fields<H, R>(input: &mut Fields<'_, H, R>) -> Result<Self, FieldError>
    where
        H: Host,
        R: Reader,
    {
        let tag = input.named_u8("iterator_state")?;
        let yielded = match tag {
            0 => return Ok(Self::Completed),
            1 => false,
            2 => true,
            3 => return Buffered::read(input).map(Self::Buffered),
            _ => return Err(SnapshotError::Invalid),
        };
        let Captured { iterator, next } = Captured::read(input)?;
        let count = f64::from_bits(input.named_u64("count_bits")?);
        let operation = Operation::read(input)?;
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

impl Operation {
    fn read<H, R>(input: &mut Fields<'_, H, R>) -> Result<Self, FieldError>
    where
        H: Host,
        R: Reader,
    {
        Ok(match input.named_u8("operation")? {
            0 => Self::Take,
            1 => Self::Drop,
            2 => Self::Map(ObjectId::new(input.named_u32("mapper_id")?)),
            3 => Self::Filter(ObjectId::new(input.named_u32("predicate_id")?)),
            4 => Self::FlatMap(ObjectId::new(input.named_u32("mapper_id")?)),
            5 => Self::Inner {
                mapper: ObjectId::new(input.named_u32("mapper_id")?),
                iterator: ObjectId::new(input.named_u32("inner_iterator_id")?),
                next: ObjectId::new(input.named_u32("inner_next_id")?),
            },
            _ => return Err(SnapshotError::Invalid),
        })
    }
}

/// The first window accumulates in frame registers. Only completed
/// full windows retain private history across yields.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Buffered {
    pub iterator: ObjectId,
    pub next: Option<ObjectId>,
    pub width: NonZeroU32,
    pub kind: BufferKind,
}

impl Buffered {
    pub const fn yielded(self) -> bool {
        match self.kind {
            BufferKind::Chunks { yielded } => yielded,
            BufferKind::Windows { .. } => false,
            BufferKind::Sliding { .. } => true,
        }
    }

    fn valid<E>(
        self,
        owner: u32,
        mut check: impl FnMut(u32, u32, Range<u32>) -> Result<bool, E>,
    ) -> Result<bool, E> {
        let BufferKind::Sliding { full, tail } = self.kind else {
            return Ok(true);
        };
        let width = self.width.get();
        let Some(retained) = width.checked_sub(1) else {
            return Ok(false);
        };
        if retained == 0 || !check(owner, full, retained..width)? {
            return Ok(false);
        }
        if let Some(tail) = tail {
            return check(full, tail, 1..retained);
        }
        Ok(true)
    }

    fn write<H, W>(
        self,
        out: &mut Encoder<'_, H, W>,
    ) -> Result<(), SnapshotError<H::Error, W::Error>>
    where
        H: Host,
        W: Writer,
    {
        out.named_u32("iterator_id", self.iterator.index())?;
        out.named_flag("has_next", self.next.is_some())?;
        if let Some(next) = self.next {
            out.named_u32("next_id", next.index())?;
        }
        out.named_u32("width", self.width.get())?;
        match self.kind {
            BufferKind::Chunks { yielded } => {
                out.named_u8("window_kind", 0)?;
                out.named_flag("yielded", yielded)
            }
            BufferKind::Windows { partial } => {
                out.named_u8("window_kind", 1)?;
                out.named_flag("partial", partial)
            }
            BufferKind::Sliding { full, tail } => {
                out.named_u8("window_kind", 2)?;
                out.named_u32("full", full)?;
                out.named_flag("has_tail", tail.is_some())?;
                if let Some(tail) = tail {
                    out.named_u32("tail", tail)?;
                }
                Ok(())
            }
        }
    }

    fn read<H, R>(input: &mut Fields<'_, H, R>) -> Result<Self, FieldError>
    where
        H: Host,
        R: Reader,
    {
        let Captured { iterator, next } = Captured::read(input)?;
        let width = NonZeroU32::new(input.named_u32("width")?).ok_or(SnapshotError::Invalid)?;
        let kind = match input.named_u8("window_kind")? {
            0 => BufferKind::Chunks {
                yielded: input.named_flag("yielded")?,
            },
            1 => BufferKind::Windows {
                partial: input.named_flag("partial")?,
            },
            2 => {
                let full = input.named_u32("full")?;
                let tail = if input.named_flag("has_tail")? {
                    Some(input.named_u32("tail")?)
                } else {
                    None
                };
                BufferKind::Sliding { full, tail }
            }
            _ => return Err(SnapshotError::Invalid),
        };
        Ok(Self {
            iterator,
            next,
            width,
            kind,
        })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BufferKind {
    Chunks {
        yielded: bool,
    },
    Windows {
        partial: bool,
    },
    /// Each block is an immutable argument list. The newer block
    /// replaces the older one when it reaches width minus one entries.
    Sliding {
        full: u32,
        tail: Option<u32>,
    },
}

/// Both live helper layouts capture these two untrusted references.
struct Captured {
    iterator: ObjectId,
    next: Option<ObjectId>,
}

impl Captured {
    fn read<H, R>(input: &mut Fields<'_, H, R>) -> Result<Self, FieldError>
    where
        H: Host,
        R: Reader,
    {
        let iterator = ObjectId::new(input.named_u32("iterator_id")?);
        let next = if input.named_flag("has_next")? {
            Some(ObjectId::new(input.named_u32("next_id")?))
        } else {
            None
        };
        Ok(Self { iterator, next })
    }
}
