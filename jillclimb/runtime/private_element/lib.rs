//! Class private elements have lexical identities and their own per-object list.
#![no_std]
#![forbid(unsafe_code)]

use core::num::NonZeroU32;

use jillclimb_policy::Fault;
use jillclimb_value::{ObjectId, PrivateId, Value};

/// The value or captured functions belonging to one private name.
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
    /// A class member declaration provides exactly one new function.
    pub const fn function(self) -> Option<ObjectId> {
        match self {
            Self::Method(id)
            | Self::Accessor {
                get: Some(id),
                set: None,
            }
            | Self::Accessor {
                get: None,
                set: Some(id),
            } => Some(id),
            Self::Field(_) | Self::Accessor { .. } => None,
        }
    }

    /// Only complementary getter and setter declarations can share a name.
    pub const fn pair(self, other: Self) -> Option<Self> {
        match (self, other) {
            (
                Self::Accessor {
                    get: Some(get),
                    set: None,
                },
                Self::Accessor {
                    get: None,
                    set: Some(set),
                },
            )
            | (
                Self::Accessor {
                    get: None,
                    set: Some(set),
                },
                Self::Accessor {
                    get: Some(get),
                    set: None,
                },
            ) => Some(Self::Accessor {
                get: Some(get),
                set: Some(set),
            }),
            _ => None,
        }
    }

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

/// Lexical and code references to check against the other restored stores.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PrivateBinding {
    Field(PrivateId),
    Method {
        name: PrivateId,
        class: ObjectId,
        element: PrivateElement,
        is_static: bool,
    },
    Instance(PrivateId),
}

/// An instance refers to its class's shared method or accessor pair.
/// A retained definition alone does not brand the constructor.
#[derive(Clone, Copy)]
pub enum Member {
    Own(PrivateElement),
    Definition(PrivateElement),
    Instance(NonZeroU32),
}

impl Member {
    pub fn pair(self, other: Self) -> Option<Self> {
        match (self, other) {
            (Self::Own(a), Self::Own(b)) => Some(Self::Own(a.pair(b)?)),
            (Self::Definition(a), Self::Definition(b)) => Some(Self::Definition(a.pair(b)?)),
            _ => None,
        }
    }
}

#[derive(Clone, Copy)]
pub struct Link {
    pub owner: ObjectId,
    pub name: PrivateId,
    pub member: Member,
    pub previous: Option<NonZeroU32>,
}

impl Link {
    pub fn check<E>(&self, owner: ObjectId, index: NonZeroU32) -> Result<(), Fault<E>> {
        if self.owner != owner
            || index.get() <= owner.index()
            || self.previous.is_some_and(|p| p >= index)
            || matches!(self.member, Member::Instance(origin) if origin >= index)
        {
            return Err(Fault::InvalidState);
        }
        Ok(())
    }

    pub const fn binding(self) -> PrivateBinding {
        match self.member {
            Member::Own(PrivateElement::Field(_)) => PrivateBinding::Field(self.name),
            Member::Own(element) | Member::Definition(element) => PrivateBinding::Method {
                name: self.name,
                class: self.owner,
                element,
                is_static: matches!(self.member, Member::Own(_)),
            },
            Member::Instance(_) => PrivateBinding::Instance(self.name),
        }
    }

    /// Only a constructor definition for the same name can supply the
    /// captured functions. Each function must precede the installed brand.
    pub fn capture<E>(
        self,
        origin: NonZeroU32,
        name: PrivateId,
        installed: u32,
    ) -> Result<PrivateElement, Fault<E>> {
        self.check(self.owner, origin)?;
        let Member::Definition(element) = self.member else {
            return Err(Fault::InvalidState);
        };
        if origin.get() >= installed
            || name != self.name
            || matches!(element, PrivateElement::Field(_))
        {
            return Err(Fault::InvalidState);
        }
        element.check_functions(|id| {
            if id.index() >= installed {
                return Err(Fault::InvalidState);
            }
            Ok(())
        })?;
        Ok(element)
    }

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
            link.check(owner, index)?;
            if link.name == name {
                match link.member {
                    Member::Own(element) => return Ok(Some((index.get(), element))),
                    Member::Instance(origin) => {
                        let element = read(origin.get())?.capture(origin, name, index.get())?;
                        return Ok(Some((index.get(), element)));
                    }
                    Member::Definition(_) => {}
                }
            }
            next = link.previous;
        }
        Ok(None)
    }
}
