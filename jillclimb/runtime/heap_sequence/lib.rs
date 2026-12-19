//! Snapshot records can reserve adjacent slots. Derive the owner of
//! each captured argument or joint iterator input from the checked prefix.
#![no_std]
#![forbid(unsafe_code)]

use core::num::NonZeroU32;

use jillclimb_heap_record::Record;
use jillclimb_intrinsic::{Intrinsic, WellKnownSymbol};
use jillclimb_object_kind::ObjectKind;
use jillclimb_policy::{Fault, Host};
use jillclimb_snapshot::{Decoder, Reader, SnapshotError};
use jillclimb_value::{ObjectId, RealmId};

/// Host storage can replay an entire row from the same position in another
/// heap. Keep both addresses private until the borrowed row is authenticated.
#[derive(Clone, Copy)]
pub struct GlobalLink<O> {
    owner: O,
    realm: RealmId,
    scope: Option<NonZeroU32>,
}

impl<O: Copy + Eq> GlobalLink<O> {
    /// A rollback can reuse the table position. Until the scope commits,
    /// the host receives only a marker, never a replayable scope address.
    pub const fn newest(owner: O, realm: RealmId) -> Self {
        Self {
            owner,
            realm,
            scope: None,
        }
    }

    pub const fn committed(owner: O, realm: RealmId, scope: NonZeroU32) -> Self {
        Self {
            owner,
            realm,
            scope: Some(scope),
        }
    }

    pub const fn at(self, index: u32) -> bool {
        matches!(index.checked_add(1), Some(start) if start == self.realm.index())
    }

    pub fn resolve<E>(
        self,
        owner: Option<O>,
        newest: Option<(RealmId, NonZeroU32)>,
        index: u32,
    ) -> Result<(RealmId, NonZeroU32), Fault<E>> {
        if owner != Some(self.owner) || !self.at(index) {
            return Err(Fault::InvalidState);
        }
        let (realm, scope) = newest.ok_or(Fault::InvalidState)?;
        if self.realm == realm {
            if self.scope.is_some_and(|prior| prior != scope) {
                return Err(Fault::InvalidState);
            }
            return Ok((realm, scope));
        }
        let prior = self.scope.ok_or(Fault::InvalidState)?;
        if self.realm.index() >= realm.index() || prior >= scope {
            return Err(Fault::InvalidState);
        }
        Ok((self.realm, prior))
    }
}

/// A vacancy can authorize publication only in its original heap and slot.
#[derive(Clone, Copy)]
pub struct RootVacancy<O> {
    owner: O,
    index: u32,
}

impl<O: Copy + Eq> RootVacancy<O> {
    pub const fn new(owner: O, index: u32) -> Self {
        Self { owner, index }
    }

    pub fn check<E>(self, owner: Option<O>, index: u32) -> Result<(), Fault<E>> {
        if Some(self.owner) != owner || self.index != index {
            return Err(Fault::InvalidState);
        }
        Ok(())
    }
}

#[derive(Clone, Copy)]
enum Capture {
    Arguments(ObjectId),
    Items(ObjectId),
}

/// Read one record at a time. Finish decoding the record before
/// entering the heap reconstruction frame. No record buffer is needed.
pub fn read<'a, H, R, Q>(
    input: &mut Decoder<'a, H, R>,
    slots: usize,
    mut stage: impl FnMut(
        &mut Decoder<'a, H, R>,
        Record<Q>,
        u32,
        Option<ObjectId>,
    ) -> Result<(), SnapshotError<H::Error, R::Error>>,
) -> Result<(), SnapshotError<H::Error, R::Error>>
where
    Q: Copy + Default,
    H: Host,
    R: Reader,
{
    let mut start = 0usize;
    let mut roots_end = 0;
    let mut duration_tail = false;
    let mut capture = None;
    let mut end = 0;
    for index in 0..slots {
        input.begin("slot")?;
        let mut record = Record::read(input)?;
        input.end()?;
        if matches!(record, Record::DurationTail(_)) != duration_tail {
            return Err(SnapshotError::Invalid);
        }
        duration_tail = matches!(
            record,
            Record::Object {
                kind: ObjectKind::Duration(_),
                ..
            }
        );
        if index == start && matches!(record, Record::Root(_)) {
            let symbols = if index == 0 {
                WellKnownSymbol::ALL.len()
            } else {
                0
            };
            roots_end = start
                .checked_add(Intrinsic::ALL.len())
                .and_then(|end| end.checked_add(symbols))
                .ok_or(Fault::Overflow)?;
        }
        // v30 added three roots. The last old intrinsic slot now holds
        // all four identities; growing the table would renumber live handles.
        let compact = index.checked_sub(start) == Some(Intrinsic::LegacyArguments.index());
        if compact
            && input.legacy_realms()
            && let Record::Root(id) = record
        {
            record = Record::CompactRoot(id);
        }
        if matches!(record, Record::CompactRoot(_)) {
            if !compact {
                return Err(SnapshotError::Invalid);
            }
            roots_end = roots_end.checked_sub(3).ok_or(SnapshotError::Invalid)?;
        }
        if matches!(record, Record::Root(_) | Record::CompactRoot(_)) != (index < roots_end) {
            return Err(SnapshotError::Invalid);
        }
        if index >= end {
            capture = None;
        }
        if matches!(record, Record::BoundArgument(_))
            != matches!(capture, Some(Capture::Arguments(_)))
            || matches!(record, Record::JointItem(_)) != matches!(capture, Some(Capture::Items(_)))
        {
            return Err(SnapshotError::Invalid);
        }
        let owner = match capture {
            Some(Capture::Arguments(id) | Capture::Items(id)) => Some(id),
            None => None,
        };
        let slot = u32::try_from(index).map_err(|_| Fault::Overflow)?;
        if let Record::Object { kind, .. } = &record {
            let following = if let ObjectKind::BoundFunction { count, .. } = kind {
                // The owner and a mandatory receiver precede the arguments.
                Some((Capture::Arguments(ObjectId::new(slot)), *count, 2))
            } else if let ObjectKind::JointIterator(joint) = kind {
                Some((Capture::Items(ObjectId::new(slot)), joint.count, 1))
            } else {
                None
            };
            if let Some((next, count, prefix)) = following {
                let count = usize::try_from(count).map_err(|_| Fault::Overflow)?;
                end = index
                    .checked_add(count)
                    .and_then(|n| n.checked_add(prefix))
                    .filter(|&n| n <= slots)
                    .ok_or(SnapshotError::Invalid)?;
                capture = Some(next);
            }
        }
        // The primary table owns the shared well-known symbols. Each
        // subsequent realm marker requires a full table of intrinsic roots.
        if matches!(record, Record::Realm(_)) {
            if roots_end == 0 {
                return Err(SnapshotError::Invalid);
            }
            start = index.checked_add(1).ok_or(Fault::Overflow)?;
            roots_end = start.checked_add(1).ok_or(Fault::Overflow)?;
        }
        stage(input, record, slot, owner)?;
    }
    if duration_tail || roots_end > slots {
        return Err(SnapshotError::Invalid);
    }
    Ok(())
}
