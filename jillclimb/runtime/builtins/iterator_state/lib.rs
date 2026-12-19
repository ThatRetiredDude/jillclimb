//! Internal state of synchronous iterator helpers at a yield boundary.
#![no_std]

use core::num::NonZeroU32;
use core::ops::Range;

use jillclimb_length::Length;
use jillclimb_policy::Host;
use jillclimb_snapshot::{Decoder, Encoder, FieldError, Fields, Reader, SnapshotError, Writer};
use jillclimb_value::ObjectId;

const LAST_COUNTER: f64 = 9_007_199_254_740_992.0;

/// Only next and return can advance an existing iterator helper.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Command {
    Next,
    Return,
}

/// A lazy helper retains its own captures while a native frame executes. A buffered helper
/// keeps its capture while reading so only its own history can advance.
/// A completed helper retains no user objects.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum State {
    Suspended(Cursor),
    Buffered(Buffered),
    Reading(Buffered),
    Executing(Active),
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
            Self::Executing(_) | Self::Reading(_) => return Ok(false),
            Self::Completed => return Ok(true),
            Self::Buffered(buffer) => {
                if !captured(buffer.iterator, buffer.next, buffer.yielded())? {
                    return Ok(false);
                }
                return buffer.valid(owner, check_block);
            }
            Self::Suspended(cursor) => cursor,
        };
        if !captured(cursor.iterator, cursor.next, cursor.position.yielded())? {
            return Ok(false);
        }
        let callback = match cursor.position.fields().0 {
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
            Self::Executing(_) | Self::Reading(_) => return Err(SnapshotError::Invalid),
            Self::Completed => return out.named_u8("iterator_state", 0),
            Self::Buffered(buffer) => {
                out.named_u8("iterator_state", 3)?;
                return buffer.write(out);
            }
            Self::Suspended(cursor) => cursor,
        };
        out.named_u8(
            "iterator_state",
            if cursor.position.yielded() { 2 } else { 1 },
        )?;
        out.named_u32("iterator_id", cursor.iterator.index())?;
        out.named_flag("has_next", cursor.next.is_some())?;
        if let Some(next) = cursor.next {
            out.named_u32("next_id", next.index())?;
        }
        let (operation, count) = cursor.position.fields();
        out.named_u64("count_bits", count.to_bits())?;
        match operation {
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
        let position = Position::parse(operation, count, yielded).ok_or(SnapshotError::Invalid)?;
        Ok(Self::Suspended(Cursor {
            iterator,
            next,
            position,
        }))
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Cursor {
    pub iterator: ObjectId,
    pub next: Option<ObjectId>,
    pub position: Position,
}

/// Store the fixed outer capture without duplicating the flattened inner
/// record. A second full Cursor variant would enlarge every heap slot.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Active {
    iterator: ObjectId,
    next: Option<ObjectId>,
    operation: ActiveOp,
}

impl Active {
    pub fn new(cursor: Cursor) -> Self {
        let operation = match cursor.position {
            Position::Start(Start::Take(n)) => ActiveOp::Take(n),
            Position::Yielded(Yielded::Take(n)) => ActiveOp::Take(n.limit()),
            Position::Start(Start::Drop(_)) | Position::Yielded(Yielded::Dropped) => ActiveOp::Drop,
            Position::Start(Start::Map(f)) => ActiveOp::Map(f, Advanced::FIRST),
            Position::Yielded(Yielded::Map(f, n)) => ActiveOp::Map(f, n.advance()),
            Position::Start(Start::Filter(f)) | Position::Yielded(Yielded::Filter(f, _)) => {
                ActiveOp::Filter(f)
            }
            Position::Start(Start::FlatMap(f))
            | Position::Yielded(Yielded::Inner(Inner { mapper: f, .. }, _)) => ActiveOp::FlatMap(f),
        };
        Self {
            iterator: cursor.iterator,
            next: cursor.next,
            operation,
        }
    }

    pub fn advance(self, step: LazyYield) -> Option<Cursor> {
        let position = match (self.operation, step) {
            (ActiveOp::Take(n), LazyYield::One) => Yielded::Take(n.decrement()?),
            (ActiveOp::Drop, LazyYield::One) => Yielded::Dropped,
            (ActiveOp::Map(f, n), LazyYield::One) => Yielded::Map(f, n),
            (ActiveOp::Filter(f), LazyYield::Filter(index)) => Yielded::Filter(f, index),
            (
                ActiveOp::FlatMap(mapper),
                LazyYield::Inner {
                    iterator,
                    next,
                    index,
                },
            ) => Yielded::Inner(
                Inner {
                    mapper,
                    iterator,
                    next,
                },
                index,
            ),
            _ => return None,
        };
        Some(Cursor {
            iterator: self.iterator,
            next: self.next,
            position: Position::Yielded(position),
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum ActiveOp {
    Take(Limit),
    Drop,
    Map(ObjectId, Advanced),
    Filter(ObjectId),
    FlatMap(ObjectId),
}

/// A native frame cannot supply the outer source, next method or callback.
#[derive(Clone, Copy, Debug)]
pub enum LazyYield {
    One,
    Filter(Advanced),
    Inner {
        iterator: ObjectId,
        next: ObjectId,
        index: Advanced,
    },
}

/// A filter that rejected an item or a flatMap between inner iterators
/// has advanced its counter, but cannot suspend the helper at that point.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Position {
    Start(Start),
    Yielded(Yielded),
}

impl Position {
    fn parse(op: Operation, n: f64, yielded: bool) -> Option<Self> {
        if n.is_sign_negative() || n.is_nan() || (n.is_finite() && n % 1.0 != 0.0) {
            return None;
        }
        if yielded {
            let action = match op {
                Operation::Take if n < LAST_COUNTER - 1.0 || n.is_infinite() => {
                    Yielded::Take(Remaining(n))
                }
                Operation::Drop if n == 0.0 => Yielded::Dropped,
                Operation::Map(f) => Yielded::Map(f, Advanced::parse(n)?),
                Operation::Filter(f) => Yielded::Filter(f, Advanced::parse(n)?),
                Operation::Inner {
                    mapper,
                    iterator,
                    next,
                } => Yielded::Inner(
                    Inner {
                        mapper,
                        iterator,
                        next,
                    },
                    Advanced::parse(n)?,
                ),
                Operation::Take | Operation::Drop | Operation::FlatMap(_) => return None,
            };
            return Some(Self::Yielded(action));
        }
        let action = match op {
            Operation::Take if n < LAST_COUNTER || n.is_infinite() => Start::Take(Limit(n)),
            Operation::Drop if n < LAST_COUNTER || n.is_infinite() => Start::Drop(Limit(n)),
            Operation::Map(f) if n == 0.0 => Start::Map(f),
            Operation::Filter(f) if n == 0.0 => Start::Filter(f),
            Operation::FlatMap(f) if n == 0.0 => Start::FlatMap(f),
            Operation::Take
            | Operation::Drop
            | Operation::Map(_)
            | Operation::Filter(_)
            | Operation::FlatMap(_)
            | Operation::Inner { .. } => return None,
        };
        Some(Self::Start(action))
    }

    pub const fn yielded(self) -> bool {
        matches!(self, Self::Yielded(_))
    }

    const fn fields(self) -> (Operation, f64) {
        match self {
            Self::Start(start) => match start {
                Start::Take(n) => (Operation::Take, n.0),
                Start::Drop(n) => (Operation::Drop, n.0),
                Start::Map(f) => (Operation::Map(f), 0.0),
                Start::Filter(f) => (Operation::Filter(f), 0.0),
                Start::FlatMap(f) => (Operation::FlatMap(f), 0.0),
            },
            Self::Yielded(action) => match action {
                Yielded::Take(n) => (Operation::Take, n.0),
                Yielded::Dropped => (Operation::Drop, 0.0),
                Yielded::Map(f, n) => (Operation::Map(f), n.0),
                Yielded::Filter(f, n) => (Operation::Filter(f), n.0),
                Yielded::Inner(
                    Inner {
                        mapper,
                        iterator,
                        next,
                    },
                    index,
                ) => (
                    Operation::Inner {
                        mapper,
                        iterator,
                        next,
                    },
                    index.0,
                ),
            },
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Start {
    Take(Limit),
    Drop(Limit),
    Map(ObjectId),
    Filter(ObjectId),
    FlatMap(ObjectId),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Yielded {
    Take(Remaining),
    Dropped,
    Map(ObjectId, Advanced),
    Filter(ObjectId, Advanced),
    Inner(Inner, Advanced),
}

/// Keep the advanced index beside these three IDs in each variant.
/// Nesting the aligned counter here adds padding to every heap slot.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Inner {
    pub mapper: ObjectId,
    pub iterator: ObjectId,
    pub next: ObjectId,
}

/// Infinity or a nonnegative integral limit strictly below 2^53.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Limit(f64);

impl Limit {
    pub const ZERO: Self = Self(0.0);
    pub const INFINITY: Self = Self(f64::INFINITY);

    pub fn finite(n: Length) -> Self {
        Self(n.number())
    }

    pub const fn number(self) -> f64 {
        self.0
    }

    pub fn decrement(self) -> Option<Remaining> {
        if self.0 == 0.0 {
            None
        } else {
            Some(Remaining(self.0 - 1.0))
        }
    }
}

/// At least one item was taken. Finite counts are at most 2^53 - 2.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Remaining(f64);

impl Remaining {
    pub const fn limit(self) -> Limit {
        Limit(self.0)
    }
}

/// The index after a callback. Binary64 addition saturates at 2^53.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Advanced(f64);

impl Advanced {
    pub const FIRST: Self = Self(1.0);

    fn parse(n: f64) -> Option<Self> {
        (n > 0.0 && n <= LAST_COUNTER).then_some(Self(n))
    }

    pub const fn number(self) -> f64 {
        self.0
    }

    pub fn advance(self) -> Self {
        Self(self.0 + 1.0)
    }
}

/// Wire operation. The tag alone does not establish a valid yield point.
#[derive(Clone, Copy, Debug)]
enum Operation {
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
