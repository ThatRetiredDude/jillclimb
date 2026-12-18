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

    pub fn gc(&mut self, gc: &mut jillclimb_gc::Gc<'_>) -> jillclimb_gc::Result {
        self.id = gc.object(self.id)?;
        match &mut self.link {
            Link::Head(group) => {
                group.callback = gc.object(group.callback)?;
                group.last = gc.object(group.last)?;
            }
            Link::Following { first, previous } => {
                *first = gc.object(*first)?;
                *previous = gc.object(*previous)?;
            }
        }
        if let Some(Ok(value) | Err(value)) = &mut self.result {
            *value = gc.value(*value)?;
        }
        Ok(())
    }

    pub fn write_snapshot<H, W>(
        &self,
        out: &mut Encoder<'_, H, W>,
    ) -> Result<(), SnapshotError<H::Error, W::Error>>
    where
        H: Host,
        W: Writer,
    {
        out.begin("element")?;
        out.named_u32("id", self.id.index())?;
        match self.link {
            Link::Head(group) => {
                let tag = match group.kind {
                    Kind::All => 0,
                    Kind::AllSettled => 1,
                    Kind::Any => 2,
                };
                out.named_u8("link", tag)?;
                out.named_u32("callback_id", group.callback.index())?;
                out.named_u32("last_id", group.last.index())?;
                out.named_flag("closed", group.closed)?;
            }
            Link::Following { first, previous } => {
                out.named_u8("link", 3)?;
                out.named_u32("first_id", first.index())?;
                out.named_u32("previous_id", previous.index())?;
            }
        }
        match self.result {
            None => out.named_u8("result", 0),
            Some(Ok(value)) => {
                out.named_u8("result", 1)?;
                out.named_value("value", value)
            }
            Some(Err(reason)) => {
                out.named_u8("result", 2)?;
                out.named_value("reason", reason)
            }
        }?;
        out.end()
    }

    pub fn read_snapshot<H, R>(
        input: &mut Decoder<'_, H, R>,
    ) -> Result<Self, SnapshotError<H::Error, R::Error>>
    where
        H: Host,
        R: Reader,
    {
        input.begin("element")?;
        let id = ObjectId::new(input.named_u32("id")?);
        let tag = input.named_u8("link")?;
        let link = if tag == 3 {
            let first = ObjectId::new(input.named_u32("first_id")?);
            let previous = ObjectId::new(input.named_u32("previous_id")?);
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
            let callback = ObjectId::new(input.named_u32("callback_id")?);
            let last = ObjectId::new(input.named_u32("last_id")?);
            if last.index() < id.index() {
                return Err(SnapshotError::Invalid);
            }
            Link::Head(Group {
                kind,
                callback,
                last,
                closed: input.named_flag("closed")?,
            })
        };
        let result = match input.named_u8("result")? {
            0 => None,
            1 => Some(Ok(input.named_value("value")?)),
            2 => Some(Err(input.named_value("reason")?)),
            _ => return Err(SnapshotError::Invalid),
        };
        input.end()?;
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
