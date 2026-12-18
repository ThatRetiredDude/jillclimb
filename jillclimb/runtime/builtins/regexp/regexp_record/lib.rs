//! Realm-local match history for the optional legacy `RegExp` accessors.
//! Captures are UTF-16 ranges into a single immutable subject.

#![no_std]

use core::ops::Range;

use jillclimb_policy::{Fault, Host};
use jillclimb_snapshot::{
    Decoder, Encoder, Reader, Snapshot, SnapshotError, ValidateSnapshot, Writer,
};
use jillclimb_snapshot_derive::Snapshot;
use jillclimb_value::StringId;

/// A Number's decimal spelling is the longest inline primitive subject.
pub const INLINE: usize = 25;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Field {
    Input,
    LastMatch,
    LastParen,
    LeftContext,
    RightContext,
    Capture(u8),
}

/// Two records keep the inline subject and eleven ranges out of every
/// object. Missing captures and the initial values read as empty strings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct History {
    head: Head,
    tail: Tail,
}

impl History {
    pub fn empty() -> Self {
        let subject = Subject::Inline {
            bytes: [0; INLINE],
            len: 0,
        };
        let mut result = Self::invalid();
        result.head.subject = Some(subject);
        result
    }

    pub fn invalid() -> Self {
        Self {
            head: Head::default(),
            tail: Tail::default(),
        }
    }

    pub const fn join(head: Head, tail: Tail) -> Self {
        Self { head, tail }
    }

    pub const fn split(self) -> (Head, Tail) {
        (self.head, self.tail)
    }

    /// The last numbered capture may be past the nine named accessors.
    /// Lookarounds can capture text outside the whole match.
    pub fn matched<E>(
        subject: Subject,
        count: u32,
        get: impl Fn(u32) -> Option<Range<usize>>,
    ) -> Result<Self, Fault<E>> {
        let mut record = Self::invalid();
        record.head.subject = Some(subject);
        record.head.whole = Span::new(get(0).ok_or(Fault::InvalidState)?)?;
        for index in 1..=count.min(9) {
            let range = Span::new(get(index).unwrap_or_default())?;
            if index == 1 {
                record.head.first = range;
            } else {
                let at = usize::try_from(index.checked_sub(2).ok_or(Fault::Overflow)?)
                    .map_err(|_| Fault::Overflow)?;
                *record.tail.0.get_mut(at).ok_or(Fault::InvalidState)? = range;
            }
            record.head.last = range;
        }
        if count > 9 {
            record.head.last = Span::new(get(count).unwrap_or_default())?;
        }
        Ok(record)
    }

    pub const fn subject(&self) -> Option<&Subject> {
        self.head.subject.as_ref()
    }

    pub const fn input_override(&self) -> Option<StringId> {
        self.head.input
    }

    pub const fn set_input(&mut self, input: StringId) {
        self.head.input = Some(input);
    }

    /// Restoration must validate string handles after reading the full heap.
    /// A disabled history has no subject and can only retain the input override.
    pub fn valid<E>(
        &self,
        length: impl Fn(StringId) -> Result<usize, Fault<E>>,
    ) -> Result<bool, Fault<E>> {
        if let Some(id) = self.head.input {
            length(id)?;
        }
        let size = match self.subject() {
            None => 0,
            Some(Subject::String(id)) => length(*id)?,
            Some(Subject::Inline { bytes, len }) => {
                let len = usize::from(*len);
                let Some(prefix) = bytes.get(..len) else {
                    return Ok(false);
                };
                if !prefix.is_ascii() {
                    return Ok(false);
                }
                len
            }
        };
        let size = u32::try_from(size).map_err(|_| Fault::Overflow)?;
        let first = [self.head.whole, self.head.last, self.head.first];
        for span in first.iter().chain(&self.tail.0) {
            if span.start > span.end || span.end > size {
                return Ok(false);
            }
        }
        Ok(true)
    }

    pub fn span<E>(&self, field: Field, size: usize) -> Result<Range<usize>, Fault<E>> {
        let range = match field {
            Field::Input => 0..size,
            Field::LastMatch => self.head.whole.range()?,
            Field::LastParen => self.head.last.range()?,
            Field::LeftContext => 0..self.head.whole.range()?.start,
            Field::RightContext => self.head.whole.range()?.end..size,
            Field::Capture(1) => self.head.first.range()?,
            Field::Capture(n) => {
                let index = n.checked_sub(2).ok_or(Fault::InvalidState)?;
                self.tail
                    .0
                    .get(usize::from(index))
                    .ok_or(Fault::InvalidState)?
                    .range()?
            }
        };
        if range.start > range.end || range.end > size {
            return Err(Fault::InvalidState);
        }
        Ok(range)
    }
}

/// Non-string primitives have ASCII spellings, so a boolean match can
/// retain them without interning a new string.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Subject {
    String(StringId),
    Inline { bytes: [u8; INLINE], len: u8 },
}

impl Subject {
    pub fn inline<E>(input: &[u16]) -> Result<Self, Fault<E>> {
        let len = u8::try_from(input.len()).map_err(|_| Fault::Overflow)?;
        let mut bytes = [0; INLINE];
        let dest = bytes.get_mut(..input.len()).ok_or(Fault::InvalidState)?;
        for (&unit, byte) in input.iter().zip(dest) {
            *byte = u8::try_from(unit).map_err(|_| Fault::InvalidState)?;
            if !byte.is_ascii() {
                return Err(Fault::InvalidState);
            }
        }
        Ok(Self::Inline { bytes, len })
    }
}

/// First slot after the realm's original constructor.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Head {
    subject: Option<Subject>,
    input: Option<StringId>,
    whole: Span,
    last: Span,
    first: Span,
}

impl Head {
    pub fn gc(&mut self, gc: &mut jillclimb_gc::Gc<'_>) -> jillclimb_gc::Result {
        if let Some(Subject::String(id)) = &mut self.subject {
            *id = gc.string(*id)?;
        }
        if let Some(id) = &mut self.input {
            *id = gc.string(*id)?;
        }
        Ok(())
    }
    pub fn write<H, W>(
        &self,
        out: &mut Encoder<'_, H, W>,
    ) -> Result<(), SnapshotError<H::Error, W::Error>>
    where
        H: Host,
        W: Writer,
    {
        match &self.subject {
            None => out.named_u8("subject_kind", 0)?,
            Some(Subject::String(id)) => {
                out.named_u8("subject_kind", 1)?;
                out.named_u32("subject_id", id.index())?;
            }
            Some(Subject::Inline { bytes, len }) => {
                out.named_u8("subject_kind", 2)?;
                out.named_u8("subject_length", *len)?;
                for &byte in bytes
                    .get(..usize::from(*len))
                    .ok_or(SnapshotError::Invalid)?
                {
                    out.named_u8("subject_byte", byte)?;
                }
            }
        }
        out.named_flag("has_input", self.input.is_some())?;
        if let Some(id) = self.input {
            out.named_u32("input_id", id.index())?;
        }
        self.whole.write_snapshot(out, "whole")?;
        self.last.write_snapshot(out, "last")?;
        self.first.write_snapshot(out, "first")
    }

    pub fn read<H, R>(
        input: &mut Decoder<'_, H, R>,
    ) -> Result<Self, SnapshotError<H::Error, R::Error>>
    where
        H: Host,
        R: Reader,
    {
        let subject = match input.named_u8("subject_kind")? {
            0 => None,
            1 => Some(Subject::String(StringId::new(
                input.named_u32("subject_id")?,
            ))),
            2 => {
                let len = input.named_u8("subject_length")?;
                let mut bytes = [0; INLINE];
                for dest in bytes
                    .get_mut(..usize::from(len))
                    .ok_or(SnapshotError::Invalid)?
                {
                    *dest = input.named_u8("subject_byte")?;
                    if !dest.is_ascii() {
                        return Err(SnapshotError::Invalid);
                    }
                }
                Some(Subject::Inline { bytes, len })
            }
            _ => return Err(SnapshotError::Invalid),
        };
        let replacement = if input.named_flag("has_input")? {
            Some(StringId::new(input.named_u32("input_id")?))
        } else {
            None
        };
        Ok(Self {
            subject,
            input: replacement,
            whole: Span::read_snapshot(input, "whole")?,
            last: Span::read_snapshot(input, "last")?,
            first: Span::read_snapshot(input, "first")?,
        })
    }
}

/// Captures two through nine.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Tail([Span; 8]);

impl Tail {
    pub fn write<H, W>(
        &self,
        out: &mut Encoder<'_, H, W>,
    ) -> Result<(), SnapshotError<H::Error, W::Error>>
    where
        H: Host,
        W: Writer,
    {
        for span in &self.0 {
            span.write_snapshot(out, "capture")?;
        }
        Ok(())
    }

    pub fn read<H, R>(
        input: &mut Decoder<'_, H, R>,
    ) -> Result<Self, SnapshotError<H::Error, R::Error>>
    where
        H: Host,
        R: Reader,
    {
        let mut captures = Self::default();
        for span in &mut captures.0 {
            *span = Span::read_snapshot(input, "capture")?;
        }
        Ok(captures)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Snapshot)]
#[snapshot(validate)]
struct Span {
    start: u32,
    end: u32,
}

impl Span {
    fn new<E>(range: Range<usize>) -> Result<Self, Fault<E>> {
        if range.start > range.end {
            return Err(Fault::InvalidState);
        }
        Ok(Self {
            start: u32::try_from(range.start).map_err(|_| Fault::Overflow)?,
            end: u32::try_from(range.end).map_err(|_| Fault::Overflow)?,
        })
    }

    fn range<E>(self) -> Result<Range<usize>, Fault<E>> {
        let start = usize::try_from(self.start).map_err(|_| Fault::Overflow)?;
        let end = usize::try_from(self.end).map_err(|_| Fault::Overflow)?;
        Ok(start..end)
    }
}

impl ValidateSnapshot for Span {
    fn validate_snapshot(&self) -> bool {
        self.start <= self.end
    }
}
