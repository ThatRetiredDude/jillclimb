//! Weak identities and finalization registrations. The heap checks symbol
//! eligibility and creation order before exposing decoded references.
#![no_std]
#![forbid(unsafe_code)]

use jillclimb_policy::Host;
use jillclimb_snapshot::{Decoder, Encoder, Reader, SnapshotError, Writer};
use jillclimb_value::{ObjectId, SymbolId, Value};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Target {
    Object(ObjectId),
    Symbol(SymbolId),
}

impl Target {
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
    ) -> Result<Self, SnapshotError<H::Error, R::Error>>
    where
        H: Host,
        R: Reader,
    {
        match input.value()? {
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

/// `Removed` invalidates all earlier registrations with this token
/// in the same registry. One write suffices even for a repeated token.
#[derive(Clone, Copy)]
pub enum Cell {
    Registered {
        target: Target,
        held: Value,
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
                target,
                held,
                token,
            } => {
                out.flag(true)?;
                out.value(target.value())?;
                out.value(held)?;
                out.flag(token.is_some())?;
                if let Some(token) = token {
                    out.value(token.value())?;
                }
                Ok(())
            }
            Self::Removed(token) => {
                out.flag(false)?;
                out.value(token.value())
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
        if !input.flag()? {
            return Ok(Self::Removed(Target::read(input)?));
        }
        let target = Target::read(input)?;
        let held = input.value()?;
        if target.value().same_value(held) {
            return Err(SnapshotError::Invalid);
        }
        let token = if input.flag()? {
            Some(Target::read(input)?)
        } else {
            None
        };
        Ok(Self::Registered {
            target,
            held,
            token,
        })
    }
}
