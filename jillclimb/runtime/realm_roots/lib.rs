//! Original guest IDs survive a growing intrinsic table. The primary
//! realm keeps its original prefix and symbols. Missing roots follow
//! the two `RegExp` history slots appended to the original heap.
#![no_std]

use core::num::NonZeroU32;
use core::ops::Range;

use jillclimb_intrinsic::{Intrinsic, IteratorField, WellKnownSymbol};
use jillclimb_snapshot_schema::{
    MigrationError, MigrationIssue, RealmSchema, Section, SnapshotAnchor, SnapshotOrigin,
};

// First canonical writer and intrinsic count. All 15 symbols retain
// their IDs. Every subsequent schema appends a suffix of Intrinsic::ALL.
const WRITERS: &[(u16, u16)] = &[
    (250, 84),
    (257, 94),
    (259, 104),
    (262, 108),
    (392, 109),
    (493, 127),
    (494, 130),
    (564, 142),
    (652, 147),
    (678, 148),
    (679, 152),
    (729, 154),
    (730, 156),
    (797, 160),
    (888, 166),
    (1053, 168),
    (1056, 170),
    (1057, 172),
];

// 2d7460a added the adjacent history before the V11 header change.
const ADJACENT_HISTORY: u16 = 1297;

/// Placement in a primary realm. This grants no historical admission.
/// A current reader must also check all slot roles and their references.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Extension {
    start: NonZeroU32,
    prefix: u16,
}

impl Extension {
    /// Prepaid upper bound on visited entries in the local schema table.
    pub const WORK: usize = WRITERS.len();

    /// Plan an upgrade before reserving storage. The original handle
    /// domain stays closed at `slots` until all cross-store checks pass.
    pub fn plan(origin: SnapshotOrigin, slots: u32) -> Result<Option<Self>, MigrationError> {
        let Some(key) = origin.key() else {
            return Ok(None);
        };
        let at = key.ordinal();
        let error = |issue| MigrationError::Record {
            section: Section::Intrinsics,
            at,
            issue,
        };
        let (prefix, adjacent) = match key.anchor() {
            SnapshotAnchor::Original => {
                let &(_, count) = WRITERS
                    .iter()
                    .rev()
                    .find(|&&(first, _)| at >= first)
                    .ok_or_else(|| error(MigrationIssue::Schema))?;
                (count, at >= ADJACENT_HISTORY)
            }
            SnapshotAnchor::Stack => (156, false),
            SnapshotAnchor::Realms | SnapshotAnchor::Threaded | SnapshotAnchor::Integrated => {
                (172, true)
            }
        };
        if WellKnownSymbol::ALL.len() != 15 {
            return Err(error(MigrationIssue::Schema));
        }
        if adjacent {
            if usize::from(prefix) != Intrinsic::ALL.len() {
                return Err(error(MigrationIssue::Schema));
            }
            return Ok(None);
        }
        let extension =
            Self::place(prefix, slots).ok_or_else(|| error(MigrationIssue::Malformed))?;
        Ok(Some(extension))
    }

    /// Decode a current placement. Only observed prefixes are legal.
    pub fn read(prefix: u16, start: u32) -> Option<Self> {
        if !WRITERS.iter().any(|&(_, count)| count == prefix) {
            return None;
        }
        Self::place(prefix, start)
    }

    fn place(prefix: u16, start: u32) -> Option<Self> {
        let head = usize::from(prefix).checked_add(WellKnownSymbol::ALL.len())?;
        if usize::try_from(start).ok()? < head {
            return None;
        }
        let extension = Self {
            start: NonZeroU32::new(start)?,
            prefix,
        };
        u32::try_from(extension.roots()?.end).ok()?;
        Some(extension)
    }

    pub const fn start(self) -> u32 {
        self.start.get()
    }

    pub const fn prefix(self) -> u16 {
        self.prefix
    }

    /// Some writers already have every original yet predate the
    /// mandatory protocol spellings used by proxied iterator steps.
    pub fn population(self, at: u16) -> Option<Population> {
        if usize::from(self.prefix) < Intrinsic::ALL.len() {
            Some(Population::Objects(self))
        } else if at < first_field(IteratorField::Done) {
            Some(Population::Results)
        } else {
            None
        }
    }

    /// Fourteen function tokens existed at every realm writer before
    /// they acquired roots. Their original objects survive replacement
    /// or deletion of the guest-visible property.
    pub fn retains(self, name: Intrinsic) -> bool {
        name.index() < usize::from(self.prefix)
            || matches!(
                name,
                Intrinsic::ArrayValues | Intrinsic::BigIntToString | Intrinsic::PromiseResolve
            )
            || (Intrinsic::ReflectDefineProperty.index()..=Intrinsic::ReflectSetPrototypeOf.index())
                .contains(&name.index())
    }

    /// The half-open range of additional object roots, after history.
    pub fn roots(self) -> Option<Range<usize>> {
        let start = usize::try_from(self.start()).ok()?.checked_add(2)?;
        let missing = Intrinsic::ALL.len().checked_sub(usize::from(self.prefix))?;
        Some(start..start.checked_add(missing)?)
    }

    /// Map a canonical original-object ordinal to the physical root slot.
    pub fn intrinsic(self, ordinal: usize) -> Option<usize> {
        if ordinal >= Intrinsic::ALL.len() {
            return None;
        }
        let Some(extra) = ordinal.checked_sub(usize::from(self.prefix)) else {
            return Some(ordinal);
        };
        self.roots()?.start.checked_add(extra)
    }

    /// Map a physical object or symbol root back to its canonical ordinal.
    pub fn ordinal(self, slot: usize) -> Option<usize> {
        let prefix = usize::from(self.prefix);
        let Some(symbol) = slot.checked_sub(prefix) else {
            return Some(slot);
        };
        if symbol < WellKnownSymbol::ALL.len() {
            return Intrinsic::ALL.len().checked_add(symbol);
        }
        let roots = self.roots()?;
        if !roots.contains(&slot) {
            return None;
        }
        prefix.checked_add(slot.checked_sub(roots.start)?)
    }
}

/// Work remaining after every reference to the original domain has
/// been resolved. Both reservation and installation use this rule.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Population {
    Objects(Extension),
    Results,
}

impl Population {
    pub const fn work(self, declarations: usize) -> usize {
        match self {
            Self::Objects(_) => declarations,
            Self::Results => IteratorField::RESULTS.len(),
        }
    }
}

/// The private Intl symbol first precedes its object at e202a8c6 on
/// Realms and at 0e4b7204 on Integrated. Only an export of an upgraded
/// heap can place that symbol after the object.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IntlRoot {
    Ordinary(u16),
    Adjacent(u16),
    Current,
    Relocated,
}

impl IntlRoot {
    pub const fn at(origin: SnapshotOrigin) -> Self {
        let Some(key) = origin.key() else {
            if let Some(RealmSchema::RelocatedIntl) = origin.schema() {
                return Self::Relocated;
            }
            return Self::Current;
        };
        let at = key.ordinal();
        match (key.anchor(), at) {
            (SnapshotAnchor::Original | SnapshotAnchor::Stack, _)
            | (SnapshotAnchor::Realms, ..=1386)
            | (SnapshotAnchor::Integrated, ..=1417) => Self::Ordinary(at),
            (SnapshotAnchor::Realms | SnapshotAnchor::Threaded | SnapshotAnchor::Integrated, _) => {
                Self::Adjacent(at)
            }
        }
    }

    /// Original V11 bootstrap installed eight mandatory strings after
    /// the table, then the original objects in order with two extra
    /// `RegExp` history slots. Each well-known symbol consumed four slots
    /// (description, identity, property name and property). Guest writes
    /// can shadow every public name but cannot move any of these roots.
    pub fn check_primary(self, slot: usize, id: u32) -> Result<(), MigrationError> {
        const OBJECTS: usize = 172;
        const SYMBOLS: usize = 15;
        const FIRST: usize = OBJECTS + SYMBOLS + 8;
        let invalid = match self {
            Self::Ordinary(at) => MigrationError::Record {
                section: Section::Intrinsics,
                at,
                issue: MigrationIssue::Malformed,
            },
            Self::Relocated => {
                RealmSchema::RelocatedIntl.error(Section::Intrinsics, MigrationIssue::Malformed)
            }
            Self::Current | Self::Adjacent(_) => return Ok(()),
        };
        if Intrinsic::ALL.len() != OBJECTS || WellKnownSymbol::ALL.len() != SYMBOLS {
            return Err(invalid);
        }
        let expected = if slot <= Intrinsic::RegExp.index() {
            FIRST.checked_add(slot)
        } else if slot < OBJECTS {
            (FIRST + 2).checked_add(slot)
        } else if slot < OBJECTS + SYMBOLS {
            slot.checked_sub(OBJECTS)
                .and_then(|n| n.checked_mul(4))
                .and_then(|n| n.checked_add(FIRST + OBJECTS + 2 + 1))
        } else {
            None
        };
        if expected != Some(usize::try_from(id).map_err(|_| invalid)?) {
            return Err(invalid);
        }
        Ok(())
    }

    pub const fn keyed_object(self) -> Result<(), MigrationError> {
        match self {
            Self::Ordinary(at) => Err(Self::mismatch(at)),
            Self::Adjacent(_) | Self::Current | Self::Relocated => Ok(()),
        }
    }

    pub const fn appended_symbol(self) -> Result<(), MigrationError> {
        match self {
            Self::Ordinary(at) | Self::Adjacent(at) => Err(Self::mismatch(at)),
            Self::Current => {
                Err(RealmSchema::Standard
                    .error(Section::IntlFallback, MigrationIssue::WriterMismatch))
            }
            Self::Relocated => Ok(()),
        }
    }

    const fn mismatch(at: u16) -> MigrationError {
        MigrationError::Record {
            section: Section::IntlFallback,
            at,
            issue: MigrationIssue::WriterMismatch,
        }
    }
}

/// First canonical realm writer that always interned each name.
pub const fn first_field(field: IteratorField) -> u16 {
    match field {
        IteratorField::Next => 250,
        IteratorField::Return | IteratorField::Throw => 259,
        IteratorField::Done | IteratorField::Value => 1095,
    }
}
