//! Weak identities and finalization registrations. The heap checks symbol
//! eligibility and creation order before exposing decoded references.
#![no_std]

use jillclimb_policy::Host;
use jillclimb_snapshot::{Decoder, Encoder, Reader, SnapshotError, Writer};
use jillclimb_value::{ObjectId, SymbolId, Value};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Target {
    Object(ObjectId),
    Symbol(SymbolId),
}

impl Target {
    /// Keep the current conservative policy for weak references.
    pub fn gc(&mut self, gc: &mut jillclimb_gc::Gc<'_>) -> jillclimb_gc::Result {
        match self {
            Self::Object(id) => *id = gc.object(*id)?,
            Self::Symbol(id) => *id = gc.symbol(*id)?,
        }
        Ok(())
    }
    pub const fn value(self) -> Value {
        match self {
            Self::Object(id) => Value::Object(id),
            Self::Symbol(id) => Value::Symbol(id),
        }
    }

    pub const fn index(self) -> u32 {
        match self {
            Self::Object(id) => id.index(),
            Self::Symbol(id) => id.index(),
        }
    }

    pub fn read<H, R>(
        input: &mut Decoder<'_, H, R>,
        name: &'static str,
    ) -> Result<Self, SnapshotError<H::Error, R::Error>>
    where
        H: Host,
        R: Reader,
    {
        match input.named_value(name)? {
            Value::Object(id) => Ok(Self::Object(id)),
            Value::Symbol(id) => Ok(Self::Symbol(id)),
            Value::Undefined
            | Value::Null
            | Value::Boolean(_)
            | Value::Number(_)
            | Value::String(_)
            | Value::BigInt(_) => Err(SnapshotError::Invalid),
        }
    }
}

/// A registration cannot strongly retain its own target as its held value.
/// Membership and symbol eligibility are checked separately by the heap.
#[derive(Clone, Copy)]
pub struct Holding {
    target: Target,
    held: Value,
}

impl Holding {
    pub fn new(target: Target, held: Value) -> Option<Self> {
        if target.value().same_value(held) {
            return None;
        }
        Some(Self { target, held })
    }

    pub const fn target(self) -> Target {
        self.target
    }

    pub const fn held(self) -> Value {
        self.held
    }
}

/// `Removed` invalidates all earlier registrations with this token
/// in the same registry. One write suffices even for a repeated token.
#[derive(Clone, Copy)]
pub enum Cell {
    Registered {
        holding: Holding,
        token: Option<Target>,
    },
    Removed(Target),
}

impl Cell {
    pub const fn token(self) -> Option<Target> {
        match self {
            Self::Registered { token, .. } => token,
            Self::Removed(token) => Some(token),
        }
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
            Self::Registered {
                holding: Holding { target, held },
                token,
            } => {
                out.named_flag("registered", true)?;
                out.named_value("target", target.value())?;
                out.named_value("held", held)?;
                out.named_flag("has_token", token.is_some())?;
                if let Some(token) = token {
                    out.named_value("token", token.value())?;
                }
                Ok(())
            }
            Self::Removed(token) => {
                out.named_flag("registered", false)?;
                out.named_value("token", token.value())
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
        if !input.named_flag("registered")? {
            return Ok(Self::Removed(Target::read(input, "token")?));
        }
        let target = Target::read(input, "target")?;
        let held = input.named_value("held")?;
        let holding = Holding::new(target, held).ok_or(SnapshotError::Invalid)?;
        let token = if input.named_flag("has_token")? {
            Some(Target::read(input, "token")?)
        } else {
            None
        };
        Ok(Self::Registered { holding, token })
    }
}
