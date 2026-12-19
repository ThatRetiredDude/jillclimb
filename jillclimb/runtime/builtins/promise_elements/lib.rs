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
    pub const fn head(
        id: ObjectId,
        kind: Kind,
        callback: ObjectId,
    ) -> Result<Self, Fault<Infallible>> {
        if callback.index() >= id.index() {
            return Err(Fault::InvalidState);
        }
        Ok(Self {
            id,
            link: Link::Head(Group {
                kind,
                callback,
                last: id,
                closed: false,
            }),
            result: None,
        })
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

    /// Recheck the heap record when iteration resumes after a guest call.
    pub fn open(self, kind: Kind, callback: ObjectId) -> Result<OpenHead, Fault<Infallible>> {
        let Some(group) = self.group() else {
            return Err(Fault::InvalidState);
        };
        if group.closed || group.kind != kind || group.callback != callback {
            return Err(Fault::InvalidState);
        }
        Ok(OpenHead {
            id: self.id,
            group,
            result: self.result,
        })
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

    /// Only the head ends the walk. Appending and decoding establish
    /// first <= previous < id for every following element.
    pub const fn previous(self) -> Option<ObjectId> {
        match self.link {
            Link::Head(_) => None,
            Link::Following { previous, .. } => Some(previous),
        }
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
            if callback.index() >= id.index() || last.index() < id.index() {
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
enum Link {
    Head(Group),
    Following { first: ObjectId, previous: ObjectId },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Group {
    kind: Kind,
    callback: ObjectId,
    last: ObjectId,
    closed: bool,
}

impl Group {
    pub const fn kind(self) -> Kind {
        self.kind
    }

    pub const fn callback(self) -> ObjectId {
        self.callback
    }

    pub const fn last(self) -> ObjectId {
        self.last
    }

    pub const fn closed(self) -> Option<ClosedGroup> {
        if self.closed {
            Some(ClosedGroup(self))
        } else {
            None
        }
    }
}

/// An open collection read from its owner. Stage both sides of an append
/// from the same record so callers cannot supply an unrelated predecessor.
pub struct OpenHead {
    id: ObjectId,
    group: Group,
    result: Option<Result<Value, Value>>,
}

impl OpenHead {
    pub const fn append(&mut self, next: ObjectId) -> Result<Element, Fault<Infallible>> {
        let previous = self.group.last;
        if next.index() <= previous.index() {
            return Err(Fault::InvalidState);
        }
        self.group.last = next;
        Ok(Element {
            id: next,
            link: Link::Following {
                first: self.id,
                previous,
            },
            result: None,
        })
    }

    pub const fn element(self) -> Element {
        Element {
            id: self.id,
            link: Link::Head(self.group),
            result: self.result,
        }
    }

    pub const fn close(mut self) -> (Element, ClosedGroup) {
        self.group.closed = true;
        let closed = ClosedGroup(self.group);
        (self.element(), closed)
    }
}

/// Only normal iterator exhaustion or a restored closed record permits
/// publishing a nonempty collection.
pub struct ClosedGroup(Group);

impl ClosedGroup {
    pub const fn group(&self) -> Group {
        self.0
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Kind {
    All,
    AllSettled,
    Any,
}
