//! Class private elements have lexical identities and their own per-object list.
#![no_std]

use core::num::NonZeroU32;
use core::ops::Deref;

use jillclimb_policy::Fault;
use jillclimb_value::{ObjectId, PrivateId, Value};

/// The value or captured functions belonging to one private name.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PrivateElement {
    Field(Value),
    Functions(PrivateFunctions),
}

/// One class declaration publishes exactly one new function.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PrivateDeclaration {
    Method(ObjectId),
    Get(ObjectId),
    Set(ObjectId),
}

impl PrivateDeclaration {
    pub const fn function(self) -> ObjectId {
        match self {
            Self::Method(id) | Self::Get(id) | Self::Set(id) => id,
        }
    }
}

/// An installed method or nonempty set of accessor functions.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PrivateFunctions {
    Single(PrivateDeclaration),
    Pair(AccessorPair),
}

impl PrivateFunctions {
    /// Parse the two optional object references in a snapshot.
    pub fn accessors(get: Option<ObjectId>, set: Option<ObjectId>) -> Option<Self> {
        match (get, set) {
            (Some(get), Some(set)) if get != set => Some(Self::Pair(AccessorPair { get, set })),
            (Some(id), None) => Some(Self::Single(PrivateDeclaration::Get(id))),
            (None, Some(id)) => Some(Self::Single(PrivateDeclaration::Set(id))),
            _ => None,
        }
    }

    fn pair(self, other: Self) -> Option<Self> {
        use PrivateDeclaration::{Get, Set};
        match (self, other) {
            (Self::Single(Get(get)), Self::Single(Set(set)))
            | (Self::Single(Set(set)), Self::Single(Get(get))) => {
                Self::accessors(Some(get), Some(set))
            }
            _ => None,
        }
    }

    pub fn check_functions<E>(
        self,
        mut check: impl FnMut(ObjectId) -> Result<(), Fault<E>>,
    ) -> Result<(), Fault<E>> {
        match self {
            Self::Single(decl) => check(decl.function()),
            Self::Pair(pair) => {
                check(pair.get)?;
                check(pair.set)
            }
        }
    }
}

/// The two halves must come from distinct function declarations.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AccessorPair {
    get: ObjectId,
    set: ObjectId,
}

impl AccessorPair {
    pub const fn getter(self) -> ObjectId {
        self.get
    }
    pub const fn setter(self) -> ObjectId {
        self.set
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
        element: PrivateFunctions,
        is_static: bool,
    },
    Instance(PrivateId),
}

/// An instance refers to its class's shared method or accessor pair.
/// A retained definition alone does not brand the constructor.
#[derive(Clone, Copy, PartialEq)]
pub enum Member {
    Own(PrivateElement),
    Definition(PrivateFunctions),
    Instance(NonZeroU32),
}

impl Member {
    fn pair(self, other: Self) -> Option<Self> {
        match (self, other) {
            (Self::Own(PrivateElement::Functions(a)), Self::Own(PrivateElement::Functions(b))) => {
                Some(Self::Own(PrivateElement::Functions(a.pair(b)?)))
            }
            (Self::Definition(a), Self::Definition(b)) => Some(Self::Definition(a.pair(b)?)),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
pub struct Link {
    pub owner: ObjectId,
    pub name: PrivateId,
    pub member: Member,
    pub previous: Option<NonZeroU32>,
}

impl Link {
    pub fn pair(self, other: Member) -> Option<Completion> {
        Some(Completion {
            original: self,
            pair: self.member.pair(other)?,
        })
    }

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
            Member::Own(PrivateElement::Functions(element)) | Member::Definition(element) => {
                PrivateBinding::Method {
                    name: self.name,
                    class: self.owner,
                    element,
                    is_static: matches!(self.member, Member::Own(_)),
                }
            }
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
    ) -> Result<PrivateFunctions, Fault<E>> {
        self.check(self.owner, origin)?;
        let Member::Definition(element) = self.member else {
            return Err(Fault::InvalidState);
        };
        if origin.get() >= installed || name != self.name {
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
    ) -> Result<Lookup, F>
    where
        F: From<Fault<E>>,
    {
        let mut absent = Lookup::Vacant;
        while let Some(index) = next {
            let link = read(index.get())?;
            link.check(owner, index)?;
            if link.name == name {
                match link.member {
                    Member::Own(element) => return Ok(Lookup::Own(index, element)),
                    Member::Instance(origin) => {
                        let element = read(origin.get())?.capture(origin, name, index.get())?;
                        return Ok(Lookup::Own(index, PrivateElement::Functions(element)));
                    }
                    Member::Definition(_) => absent = Lookup::Definition(index),
                }
            }
            next = link.previous;
        }
        Ok(absent)
    }
}

/// A class definition reserves its name without granting private access.
/// Only stamping that same definition may use the reserved name.
pub enum Lookup {
    Vacant,
    Definition(NonZeroU32),
    Own(NonZeroU32, PrivateElement),
}

impl Lookup {
    pub const fn own(self) -> Option<(NonZeroU32, PrivateElement)> {
        match self {
            Self::Vacant | Self::Definition(_) => None,
            Self::Own(index, element) => Some((index, element)),
        }
    }

    pub fn can_stamp(self, origin: NonZeroU32) -> bool {
        match self {
            Self::Vacant => true,
            Self::Definition(index) => index == origin,
            Self::Own(..) => false,
        }
    }
}

/// A stored link has a fixed receiver, lexical name and predecessor.
#[derive(Clone, Copy)]
pub struct StoredLink(Link, NonZeroU32);

impl StoredLink {
    pub const fn new(link: Link, slot: NonZeroU32) -> Self {
        Self(link, slot)
    }

    pub const fn slot(&self) -> NonZeroU32 {
        self.1
    }

    /// The host can reorder equally sized slots on the mutable borrow.
    /// Grant access only to the selected field, never to its brand or role.
    pub fn field_mut<E>(
        &mut self,
        owner: ObjectId,
        name: PrivateId,
        index: NonZeroU32,
    ) -> Result<&mut Value, Fault<E>> {
        self.check(owner, index)?;
        if self.1 != index || self.name != name {
            return Err(Fault::InvalidState);
        }
        let Member::Own(PrivateElement::Field(value)) = &mut self.0.member else {
            return Err(Fault::InvalidState);
        };
        Ok(value)
    }
}

impl Deref for StoredLink {
    type Target = Link;

    fn deref(&self) -> &Link {
        &self.0
    }
}

/// Only complementary accessor declarations can produce a completion.
/// Recheck the original half and its owner on the actual writable view.
pub struct Completion {
    original: Link,
    pair: Member,
}

impl Completion {
    pub fn install<E>(self, live: &mut StoredLink) -> Result<(), Fault<E>> {
        if live.0 != self.original {
            return Err(Fault::InvalidState);
        }
        live.0.member = self.pair;
        Ok(())
    }
}
