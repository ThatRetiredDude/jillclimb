//! Internal state of synchronous iterator helpers at a yield boundary.
#![no_std]

use core::num::NonZeroU32;
use core::ops::Range;

use jillclimb_policy::Host;
use jillclimb_snapshot::{
    Decoder, Encoder, FieldError, Fields, MigrationError, MigrationIssue, Reader, RecordStep,
    Section, SnapshotAnchor, SnapshotError, SnapshotOrigin, Writer,
};
use jillclimb_value::ObjectId;

const CURSOR: RecordStep = RecordStep::new(Section::IteratorHelper, 994);
const BUFFERED: RecordStep = RecordStep::new(Section::IteratorHelper, 1189);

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
    /// Identify the helper layout of a qualified writer. A current
    /// image has no historical step. Heap references still require validation.
    pub fn writer_step(origin: SnapshotOrigin) -> Result<Option<RecordStep>, MigrationError> {
        let Some(key) = origin.key() else {
            return Ok(None);
        };
        let source = match key.anchor() {
            SnapshotAnchor::Original => {
                CURSOR.admit(origin)?;
                if key.ordinal() < BUFFERED.first() {
                    CURSOR
                } else {
                    BUFFERED
                }
            }
            SnapshotAnchor::Stack => {
                return Err(RecordStep::new(Section::IteratorHelper, key.ordinal())
                    .error(MigrationIssue::WriterMismatch));
            }
            SnapshotAnchor::Realms | SnapshotAnchor::Threaded | SnapshotAnchor::Integrated => {
                BUFFERED
            }
        };
        Ok(Some(source))
    }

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
            Self::Completed => return out.u8(0),
            Self::Buffered(buffer) => {
                out.u8(3)?;
                return buffer.write(out);
            }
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
        input.fields(Self::read_fields)
    }

    fn read_fields<H, R>(input: &mut Fields<'_, H, R>) -> Result<Self, FieldError>
    where
        H: Host,
        R: Reader,
    {
        let schema = Self::writer_step(input.origin())?;
        let tag = input.u8()?;
        if let Some(source) = schema
            && source.first() == CURSOR.first()
        {
            // The sole edge admits buffered histories. Completion and the
            // before/after-yield discriminants keep their original fields.
            match tag {
                0..=2 => input.work(1)?,
                3 => return Err(CURSOR.error(MigrationIssue::WriterMismatch).into()),
                _ => return Err(CURSOR.error(MigrationIssue::Malformed).into()),
            }
        }
        let yielded = match tag {
            0 => return Ok(Self::Completed),
            1 => false,
            2 => true,
            3 => return Buffered::read(input, schema).map(Self::Buffered),
            _ => return Err(SnapshotError::malformed(schema)),
        };
        let Captured { iterator, next } = Captured::read(input)?;
        let count = f64::from_bits(input.u64()?);
        let operation = Operation::read(input, schema)?;
        let cursor = Cursor {
            iterator,
            next,
            count,
            operation,
            yielded,
        };
        if !cursor.valid() {
            return Err(SnapshotError::malformed(schema));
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
    fn read<H, R>(
        input: &mut Fields<'_, H, R>,
        schema: Option<RecordStep>,
    ) -> Result<Self, FieldError>
    where
        H: Host,
        R: Reader,
    {
        Ok(match input.u8()? {
            0 => Self::Take,
            1 => Self::Drop,
            2 => Self::Map(ObjectId::new(input.u32()?)),
            3 => Self::Filter(ObjectId::new(input.u32()?)),
            4 => Self::FlatMap(ObjectId::new(input.u32()?)),
            5 => Self::Inner {
                mapper: ObjectId::new(input.u32()?),
                iterator: ObjectId::new(input.u32()?),
                next: ObjectId::new(input.u32()?),
            },
            _ => return Err(SnapshotError::malformed(schema)),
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
        out.u32(self.iterator.index())?;
        out.flag(self.next.is_some())?;
        if let Some(next) = self.next {
            out.u32(next.index())?;
        }
        out.u32(self.width.get())?;
        match self.kind {
            BufferKind::Chunks { yielded } => {
                out.u8(0)?;
                out.flag(yielded)
            }
            BufferKind::Windows { partial } => {
                out.u8(1)?;
                out.flag(partial)
            }
            BufferKind::Sliding { full, tail } => {
                out.u8(2)?;
                out.u32(full)?;
                out.flag(tail.is_some())?;
                if let Some(tail) = tail {
                    out.u32(tail)?;
                }
                Ok(())
            }
        }
    }

    fn read<H, R>(
        input: &mut Fields<'_, H, R>,
        schema: Option<RecordStep>,
    ) -> Result<Self, FieldError>
    where
        H: Host,
        R: Reader,
    {
        let Captured { iterator, next } = Captured::read(input)?;
        let width =
            NonZeroU32::new(input.u32()?).ok_or_else(|| SnapshotError::malformed(schema))?;
        let kind = match input.u8()? {
            0 => BufferKind::Chunks {
                yielded: input.flag()?,
            },
            1 => BufferKind::Windows {
                partial: input.flag()?,
            },
            2 => {
                let full = input.u32()?;
                let tail = if input.flag()? {
                    Some(input.u32()?)
                } else {
                    None
                };
                BufferKind::Sliding { full, tail }
            }
            _ => return Err(SnapshotError::malformed(schema)),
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
        let iterator = ObjectId::new(input.u32()?);
        let next = if input.flag()? {
            Some(ObjectId::new(input.u32()?))
        } else {
            None
        };
        Ok(Self { iterator, next })
    }
}
