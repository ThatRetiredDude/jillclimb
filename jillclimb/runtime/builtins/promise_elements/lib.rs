//! Internal slots of an ordered Promise combinator's element functions.
//! The first function owns the collection. Links run in reverse input
//! order, with strictly decreasing heap indices.
#![no_std]

use core::convert::Infallible;

use jillclimb_policy::{Fault, Host};
use jillclimb_snapshot::{Decoder, Encoder, Reader, SnapshotError, SnapshotRecordError, Writer};
use jillclimb_value::{ObjectId, Value};

/// A result also serves as the shared `[[AlreadyCalled]]` flag for this
/// element, including both callbacks of `Promise.allSettled`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Element {
    id: ObjectId,
    link: Link,
    result: Option<Result<Value, Value>>,
}

impl Element {
    pub const fn new(id: ObjectId, link: Link) -> Self {
        Self {
            id,
            link,
            result: None,
        }
    }

    pub const fn id(&self) -> ObjectId {
        self.id
    }

    pub const fn group(&self) -> Option<Group> {
        match self.link {
            Link::Head(group) => Some(group),
            Link::Following { .. } => None,
        }
    }

    pub const fn extend(&mut self, next: ObjectId) -> Result<(), Fault<Infallible>> {
        let Link::Head(group) = &mut self.link else {
            return Err(Fault::InvalidState);
        };
        if group.closed || next.index() <= group.last.index() {
            return Err(Fault::InvalidState);
        }
        group.last = next;
        Ok(())
    }

    pub fn close(&mut self, kind: Kind) -> Result<Group, Fault<Infallible>> {
        let Link::Head(group) = &mut self.link else {
            return Err(Fault::InvalidState);
        };
        if group.closed || group.kind != kind {
            return Err(Fault::InvalidState);
        }
        group.closed = true;
        Ok(*group)
    }

    pub const fn result(&self) -> Option<Result<Value, Value>> {
        self.result
    }

    /// The first callback wins, including for a rejection followed by a resolve.
    pub const fn capture(&mut self, result: Result<Value, Value>) {
        if self.result.is_none() {
            self.result = Some(result);
        }
    }

    pub const fn first(self) -> ObjectId {
        match self.link {
            Link::Head(_) => self.id,
            Link::Following { first, .. } => first,
        }
    }

    /// Validate the predecessor before a traversal follows it.
    pub const fn previous(self) -> Option<ObjectId> {
        if let Link::Following { first, previous } = self.link
            && previous.index() < self.id.index()
            && previous.index() >= first.index()
        {
            return Some(previous);
        }
        None
    }

    pub fn write_snapshot<H, W>(
        &self,
        out: &mut Encoder<'_, H, W>,
    ) -> Result<(), SnapshotError<H::Error, W::Error>>
    where
        H: Host,
        W: Writer,
    {
        out.u32(self.id.index())?;
        match self.link {
            Link::Head(group) => {
                let tag = match group.kind {
                    Kind::All => 0,
                    Kind::AllSettled => 1,
                    Kind::Any => 2,
                };
                out.u8(tag)?;
                out.u32(group.callback.index())?;
                out.u32(group.last.index())?;
                out.flag(group.closed)?;
            }
            Link::Following { first, previous } => {
                out.u8(3)?;
                out.u32(first.index())?;
                out.u32(previous.index())?;
            }
        }
        match self.result {
            None => out.u8(0),
            Some(Ok(value)) => {
                out.u8(1)?;
                out.value(value)
            }
            Some(Err(reason)) => {
                out.u8(2)?;
                out.value(reason)
            }
        }
    }

    pub fn read_snapshot<H, R>(
        input: &mut Decoder<'_, H, R>,
    ) -> Result<Self, SnapshotError<H::Error, R::Error>>
    where
        H: Host,
        R: Reader,
    {
        let id = ObjectId::new(input.u32()?);
        let tag = input.u8()?;
        let link = if tag == 3 {
            let first = ObjectId::new(input.u32()?);
            let previous = ObjectId::new(input.u32()?);
            if previous.index() >= id.index() || previous.index() < first.index() {
                return Err(SnapshotError::Invalid);
            }
            Link::Following { first, previous }
        } else {
            let kind = match tag {
                0 => Kind::All,
                1 => Kind::AllSettled,
                2 => Kind::Any,
                _ => return Err(SnapshotRecordError::ValueTag.into()),
            };
            let callback = ObjectId::new(input.u32()?);
            let last = ObjectId::new(input.u32()?);
            if last.index() < id.index() {
                return Err(SnapshotError::Invalid);
            }
            Link::Head(Group {
                kind,
                callback,
                last,
                closed: input.flag()?,
            })
        };
        let result = match input.u8()? {
            0 => None,
            1 => Some(Ok(input.value()?)),
            2 => Some(Err(input.value()?)),
            _ => return Err(SnapshotError::Invalid),
        };
        Ok(Self { id, link, result })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Link {
    Head(Group),
    Following { first: ObjectId, previous: ObjectId },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Group {
    pub kind: Kind,
    pub callback: ObjectId,
    pub last: ObjectId,
    /// The iterator must finish normally before a collection may settle.
    pub closed: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Kind {
    All,
    AllSettled,
    Any,
}
