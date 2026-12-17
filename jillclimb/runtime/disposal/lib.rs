//! Disposable stack slots and captured calls. Restore derives both the
//! resource links and the current owner in heap insertion order.
#![no_std]

use jillclimb_policy::Host;
use jillclimb_snapshot::{Decoder, Encoder, Reader, SnapshotError, Writer};
use jillclimb_value::{ObjectId, RealmId, Value};

/// The list retains its identity across `move`. A `use` call can capture it
/// before a guest getter transfers ownership, then append to the same list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stack {
    Original(List),
    Moved(ObjectId),
}

impl Stack {
    pub fn write<H, W>(
        self,
        out: &mut Encoder<'_, H, W>,
    ) -> Result<(), SnapshotError<H::Error, W::Error>>
    where
        H: Host,
        W: Writer,
    {
        match self {
            Self::Original(list) => {
                out.u8(0)?;
                out.flag(list.mode == Mode::Async)?;
                out.flag(list.disposed)
            }
            Self::Moved(root) => {
                out.u8(1)?;
                out.u32(root.index())
            }
        }
    }

    pub fn read<H, R>(
        input: &mut Decoder<'_, H, R>,
    ) -> Result<Self, SnapshotError<H::Error, R::Error>>
    where
        H: Host,
        R: Reader,
    {
        match input.u8()? {
            0 => {
                let mode = if input.flag()? {
                    Mode::Async
                } else {
                    Mode::Sync
                };
                let mut list = List::new(mode);
                list.disposed = input.flag()?;
                Ok(Self::Original(list))
            }
            1 => Ok(Self::Moved(ObjectId::new(input.u32()?))),
            _ => Err(SnapshotError::Invalid),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct List {
    mode: Mode,
    disposed: bool,
    latest: Option<ObjectId>,
    head: Option<ResourceId>,
}

impl List {
    pub const fn new(mode: Mode) -> Self {
        Self {
            mode,
            disposed: false,
            latest: None,
            head: None,
        }
    }

    pub const fn mode(self) -> Mode {
        self.mode
    }

    pub fn owner(self, root: ObjectId) -> Option<ObjectId> {
        if self.disposed {
            None
        } else {
            Some(self.latest.unwrap_or(root))
        }
    }

    pub const fn head(self) -> Option<ResourceId> {
        self.head
    }

    /// Restore also visits historical moves of an already disposed list.
    pub const fn transferred(mut self, to: ObjectId) -> Self {
        self.latest = Some(to);
        self
    }

    pub const fn pushed(mut self, slot: u32) -> Self {
        self.head = Some(ResourceId(slot));
        self
    }

    pub const fn disposed(mut self) -> Self {
        self.disposed = true;
        self
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Sync,
    Async,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ResourceId(u32);

impl ResourceId {
    pub const fn index(self) -> u32 {
        self.0
    }
}

/// An unobservable adopt closure or sync fallback wrapper is represented
/// by the method and arguments it captures. Empty entries require an await
/// even though there is no callable.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Action {
    Use {
        method: ObjectId,
        receiver: ObjectId,
        fallback: bool,
    },
    Adopt {
        realm: RealmId,
        method: ObjectId,
        value: Value,
    },
    Defer(ObjectId),
    Empty,
}

impl Action {
    pub fn write<H, W>(
        self,
        out: &mut Encoder<'_, H, W>,
    ) -> Result<(), SnapshotError<H::Error, W::Error>>
    where
        H: Host,
        W: Writer,
    {
        match self {
            Self::Use {
                method,
                receiver,
                fallback,
            } => {
                out.u8(0)?;
                out.u32(method.index())?;
                out.u32(receiver.index())?;
                out.flag(fallback)
            }
            Self::Adopt {
                realm,
                method,
                value,
            } => {
                out.u8(1)?;
                out.u32(realm.index())?;
                out.u32(method.index())?;
                out.value(value)
            }
            Self::Defer(method) => {
                out.u8(2)?;
                out.u32(method.index())
            }
            Self::Empty => out.u8(3),
        }
    }

    pub fn read<H, R>(
        input: &mut Decoder<'_, H, R>,
    ) -> Result<Self, SnapshotError<H::Error, R::Error>>
    where
        H: Host,
        R: Reader,
    {
        match input.u8()? {
            0 => Ok(Self::Use {
                method: ObjectId::new(input.u32()?),
                receiver: ObjectId::new(input.u32()?),
                fallback: input.flag()?,
            }),
            1 => Ok(Self::Adopt {
                realm: RealmId::new(input.u32()?),
                method: ObjectId::new(input.u32()?),
                value: input.value()?,
            }),
            2 => Ok(Self::Defer(ObjectId::new(input.u32()?))),
            3 => Ok(Self::Empty),
            _ => Err(SnapshotError::Invalid),
        }
    }
}
