//! Live module namespace properties (ECMA-262 §10.4.6).

#![no_std]

use jillclimb_policy::Fault;
use jillclimb_property::{Change, Descriptor, Kind, Partial};
use jillclimb_value::{ExportId, ObjectId, StringId, Value};

pub const TAG: [u16; 6] = [77, 111, 100, 117, 108, 101];

/// A resolution is fixed during linking. The value in a cell may change.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Target {
    Cell(ExportId),
    Namespace(ObjectId),
}

/// A private entry in increasing UTF-16 key order. Successive entries
/// have smaller slot indices. A cycle in namespace values is permitted.
#[derive(Clone, Copy)]
pub struct Export {
    pub owner: ObjectId,
    pub name: StringId,
    pub target: Target,
    pub next: Option<u32>,
}

/// A property can exist even when reading it must throw a `ReferenceError`.
#[derive(Clone, Copy, Debug)]
pub enum PropertyRead {
    Absent,
    Present(Descriptor),
    Uninitialized,
}

impl PropertyRead {
    pub const fn export(value: Option<Value>) -> Self {
        if let Some(value) = value {
            Self::Present(Descriptor {
                configurable: false,
                enumerable: true,
                kind: Kind::Data {
                    value,
                    writable: true,
                },
            })
        } else {
            Self::Uninitialized
        }
    }

    pub const fn is_present(self) -> bool {
        !matches!(self, Self::Absent)
    }

    /// Callers able to propagate a guest exception use the typed read.
    pub const fn ordinary<E>(self) -> Result<Option<Descriptor>, Fault<E>> {
        match self {
            Self::Present(desc) => Ok(Some(desc)),
            Self::Absent => Ok(None),
            // TODO(anp) Carry the guest exception through remaining callers.
            Self::Uninitialized => Err(Fault::Unsupported),
        }
    }
}

/// Only a definition that preserves the live property can succeed.
pub fn compatible(current: Value, descriptor: Partial) -> bool {
    if descriptor.configurable == Some(true) || descriptor.enumerable == Some(false) {
        return false;
    }
    match descriptor.change {
        Change::Generic => true,
        Change::Getter(_) | Change::Setter(_) | Change::Accessors { .. } => false,
        Change::Writable(writable) => writable,
        Change::Data { value, writable } => writable != Some(false) && value.same_value(current),
    }
}

/// Compare lexicographically, including numeric spellings and code units
/// belonging to supplementary characters. Equal names are forbidden.
pub fn precedes<E>(
    left: &[u16],
    right: &[u16],
    mut work: impl FnMut() -> Result<(), E>,
) -> Result<bool, E> {
    for (a, b) in left.iter().zip(right) {
        work()?;
        if a != b {
            return Ok(a < b);
        }
    }
    Ok(left.len() < right.len())
}
