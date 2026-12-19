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
}

impl List {
    pub const fn new(mode: Mode) -> Self {
        Self {
            mode,
            disposed: false,
            latest: None,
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

    /// Restore also visits historical moves of an already disposed list.
    pub const fn transferred(mut self, to: ObjectId) -> Self {
        self.latest = Some(to);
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

/// A captured call, shared by both disposable stack brands.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Method {
    Use {
        method: ObjectId,
        receiver: ObjectId,
    },
    Adopt {
        realm: RealmId,
        method: ObjectId,
        value: Value,
    },
    Defer(ObjectId),
}

/// Only asynchronous lists may wrap a synchronous method or record an
/// empty entry that requires an await without a call.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Action {
    Call(Method),
    Fallback {
        method: ObjectId,
        receiver: ObjectId,
    },
    Empty,
}

impl Action {
    /// Keep the original capture until every reference has a destination.
    pub fn traced(&self, gc: &mut jillclimb_gc::Gc<'_>) -> jillclimb_gc::Result<Self> {
        Ok(match *self {
            Self::Call(Method::Use { method, receiver }) => Self::Call(Method::Use {
                method: gc.object(method)?,
                receiver: gc.object(receiver)?,
            }),
            Self::Call(Method::Adopt {
                realm,
                method,
                value,
            }) => {
                let realm = if realm == RealmId::PRIMARY {
                    realm
                } else {
                    RealmId::new(gc.index(jillclimb_gc::Space::Heap, realm.index())?)
                };
                Self::Call(Method::Adopt {
                    realm,
                    method: gc.object(method)?,
                    value: gc.value(value)?,
                })
            }
            Self::Call(Method::Defer(method)) => Self::Call(Method::Defer(gc.object(method)?)),
            Self::Fallback { method, receiver } => Self::Fallback {
                method: gc.object(method)?,
                receiver: gc.object(receiver)?,
            },
            Self::Empty => Self::Empty,
        })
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
            Self::Call(Method::Use { method, receiver }) | Self::Fallback { method, receiver } => {
                out.named_u8("action", 0)?;
                out.named_u32("method_id", method.index())?;
                out.named_u32("receiver_id", receiver.index())?;
                out.named_flag("fallback", matches!(self, Self::Fallback { .. }))
            }
            Self::Call(Method::Adopt {
                realm,
                method,
                value,
            }) => {
                out.named_u8("action", 1)?;
                out.named_u32("registration_realm", realm.index())?;
                out.named_u32("method_id", method.index())?;
                out.named_value("value", value)
            }
            Self::Call(Method::Defer(method)) => {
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
            0 => {
                let method = ObjectId::new(input.named_u32("method_id")?);
                let receiver = ObjectId::new(input.named_u32("receiver_id")?);
                if input.named_flag("fallback")? {
                    Ok(Self::Fallback { method, receiver })
                } else {
                    Ok(Self::Call(Method::Use { method, receiver }))
                }
            }
            1 => Ok(Self::Call(Method::Adopt {
                realm: if input.legacy_realms() {
                    RealmId::PRIMARY
                } else {
                    RealmId::new(input.named_u32("registration_realm")?)
                },
                method: ObjectId::new(input.named_u32("method_id")?),
                value: input.named_value("value")?,
            })),
            2 => Ok(Self::Call(Method::Defer(ObjectId::new(
                input.named_u32("method_id")?,
            )))),
            3 => Ok(Self::Empty),
            _ => Err(SnapshotError::Invalid),
        }
    }
}
