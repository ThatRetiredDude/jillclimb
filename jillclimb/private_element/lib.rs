//! Class private elements have lexical identities and their own per-object list.
#![no_std]
#![forbid(unsafe_code)]

use core::num::NonZeroU32;

use policy::Fault;
use value::{ObjectId, PrivateId, Value};

/// A private accessor is installed once, with both halves already collected.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PrivateElement {
    Field(Value),
    Method(ObjectId),
    Accessor {
        get: Option<ObjectId>,
        set: Option<ObjectId>,
    },
}

impl PrivateElement {
    /// Check references fixed at installation. A mutable field can point to
    /// a newer object, so restore checks its value after reading the heap.
    pub fn check_functions<E>(
        self,
        mut check: impl FnMut(ObjectId) -> Result<(), Fault<E>>,
    ) -> Result<(), Fault<E>> {
        match self {
            Self::Field(_) => {}
            Self::Method(method) => check(method)?,
            Self::Accessor {
                get: None,
                set: None,
            } => return Err(Fault::InvalidState),
            Self::Accessor { get, set } => {
                if let Some(id) = get {
                    check(id)?;
                }
                if let Some(id) = set {
                    check(id)?;
                }
            }
        }
        Ok(())
    }
}

/// A setter must be called by the VM with the receiver and supplied value.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PrivateSet {
    Written,
    Reject,
    Setter(ObjectId),
}

#[derive(Clone, Copy)]
pub struct Link {
    pub owner: ObjectId,
    pub name: PrivateId,
    pub element: PrivateElement,
    pub previous: Option<NonZeroU32>,
}

impl Link {
    /// Every link follows its owner and points strictly backwards. The
    /// caller meters and checks the slot role on each visit.
    pub fn find<E, F>(
        owner: ObjectId,
        name: PrivateId,
        mut next: Option<NonZeroU32>,
        mut read: impl FnMut(u32) -> Result<Self, F>,
    ) -> Result<Option<(u32, PrivateElement)>, F>
    where
        F: From<Fault<E>>,
    {
        while let Some(index) = next {
            let link = read(index.get())?;
            if link.owner != owner
                || index.get() <= owner.index()
                || link.previous.is_some_and(|p| p >= index)
            {
                return Err(Fault::InvalidState.into());
            }
            if link.name == name {
                return Ok(Some((index.get(), link.element)));
            }
            next = link.previous;
        }
        Ok(None)
    }
}
