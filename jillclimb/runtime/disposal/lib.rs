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
    pub fn gc(&mut self, gc: &mut jillclimb_gc::Gc<'_>) -> jillclimb_gc::Result {
        match self {
            Self::Moved(root) => *root = gc.object(*root)?,
            Self::Original(list) => {
                if let Some(id) = &mut list.latest {
                    *id = gc.object(*id)?;
                }
                if let Some(id) = &mut list.head {
                    id.gc(gc)?;
                }
            }
        }
        Ok(())
    }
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
                out.named_u8("stack_kind", 0)?;
                out.named_flag("async_disposal", list.mode == Mode::Async)?;
                out.named_flag("disposed", list.disposed)
            }
            Self::Moved(root) => {
                out.named_u8("stack_kind", 1)?;
                out.named_u32("root_id", root.index())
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
        match input.named_u8("stack_kind")? {
            0 => {
                let mode = if input.named_flag("async_disposal")? {
                    Mode::Async
                } else {
                    Mode::Sync
                };
                let mut list = List::new(mode);
                list.disposed = input.named_flag("disposed")?;
                Ok(Self::Original(list))
            }
            1 => Ok(Self::Moved(ObjectId::new(input.named_u32("root_id")?))),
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
    pub fn gc(&mut self, gc: &mut jillclimb_gc::Gc<'_>) -> jillclimb_gc::Result {
        self.0 = gc.index(jillclimb_gc::Space::Heap, self.0)?;
        Ok(())
    }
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
                out.named_u8("action", 0)?;
                out.named_u32("method_id", method.index())?;
                out.named_u32("receiver_id", receiver.index())?;
                out.named_flag("fallback", fallback)
            }
            Self::Adopt {
                realm,
                method,
                value,
            } => {
                out.named_u8("action", 1)?;
                out.named_u32("registration_realm", realm.index())?;
                out.named_u32("method_id", method.index())?;
                out.named_value("value", value)
            }
            Self::Defer(method) => {
                out.named_u8("action", 2)?;
                out.named_u32("method_id", method.index())
            }
            Self::Empty => out.named_u8("action", 3),
        }
    }

    pub fn read<H, R>(
        input: &mut Decoder<'_, H, R>,
    ) -> Result<Self, SnapshotError<H::Error, R::Error>>
    where
        H: Host,
        R: Reader,
    {
        match input.named_u8("action")? {
            0 => Ok(Self::Use {
                method: ObjectId::new(input.named_u32("method_id")?),
                receiver: ObjectId::new(input.named_u32("receiver_id")?),
                fallback: input.named_flag("fallback")?,
            }),
            1 => Ok(Self::Adopt {
                // The heap must prove no other realm existed at registration.
                realm: if input.legacy_realms() {
                    RealmId::PRIMARY
                } else {
                    RealmId::new(input.named_u32("registration_realm")?)
                },
                method: ObjectId::new(input.named_u32("method_id")?),
                value: input.named_value("value")?,
            }),
            2 => Ok(Self::Defer(ObjectId::new(input.named_u32("method_id")?))),
            3 => Ok(Self::Empty),
            _ => Err(SnapshotError::Invalid),
        }
    }
}
