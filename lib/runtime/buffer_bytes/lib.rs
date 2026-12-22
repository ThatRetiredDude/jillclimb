//! Byte access for realm-local buffers that may have an external mirror.
#![no_std]
#![forbid(unsafe_code)]

use core::num::NonZeroU32;
use core::ops::Range;
use core::sync::atomic::{AtomicU32, Ordering::Relaxed};

use climb_mirror::{MemoryId, MirrorId, MirrorPayer, MirrorTransfer};

// Preserve the clean flag and layout of realm-local buffer rows.
const CLEAN: NonZeroU32 = NonZeroU32::MIN;

/// The mirror and every prefix alias must agree about pending writes.
/// Moving storage to a new owner always invalidates its mirror.
pub struct Bytes<B, K> {
    owner: K,
    mirrored: Option<NonZeroU32>,
    data: Option<B>,
}

impl<B, K: Copy> Bytes<B, K> {
    pub const fn new(owner: K, data: Option<B>) -> Self {
        Self {
            owner,
            mirrored: None,
            data,
        }
    }

    pub const fn owner(&self) -> K {
        self.owner
    }

    pub const fn dirty(&self) -> bool {
        self.mirrored.is_none()
    }

    /// Restore an acknowledged mirror after decoding its bytes or moving
    /// the backing allocation to a longer shared prefix. Do not revive
    /// an ephemeral pairing with a host-owned slice.
    pub const fn restore_clean(&mut self) {
        self.mirrored = Some(CLEAN);
    }

    pub const fn take(&mut self, owner: K) -> Self {
        self.mirrored = None;
        Self::new(owner, self.data.take())
    }
}

impl<B: AsRef<[u8]>, K> Bytes<B, K> {
    pub fn read(&self, len: usize) -> Result<&[u8], Capacity> {
        let bytes = match &self.data {
            Some(data) => data.as_ref(),
            None => &[],
        };
        if bytes.len() != len {
            return Err(Capacity);
        }
        Ok(bytes)
    }
}

impl<B: AsRef<[u8]> + AsMut<[u8]>, K> Bytes<B, K> {
    pub fn write(&mut self, len: usize) -> Result<&mut [u8], Capacity> {
        Ok(self.prepare_write(len)?.into_mut())
    }

    /// Hold the admitted host view without recording a write yet.
    pub fn prepare_write(&mut self, len: usize) -> Result<LocalWrite<'_>, Capacity> {
        let mirror = self.mirror(len)?;
        Ok(LocalWrite {
            bytes: mirror.local,
            mirrored: mirror.mirrored,
        })
    }

    pub fn mirror(&mut self, len: usize) -> Result<Mirror<'_>, Capacity> {
        self.mirror_checked(len, Capacity, || Ok(()))
    }

    /// A writable loan can clear a stop raised by the readable loan.
    /// Keep the checked slice until both bytes and acknowledgment are written.
    pub fn mirror_checked<E>(
        &mut self,
        len: usize,
        capacity: E,
        mut poll: impl FnMut() -> Result<(), E>,
    ) -> Result<Mirror<'_>, E> {
        let read = self.read(len);
        poll()?;
        let Ok(bytes) = read else {
            return Err(capacity);
        };
        let start = bytes.as_ptr();
        let local = match &mut self.data {
            Some(data) => data.as_mut(),
            None => &mut [],
        };
        poll()?;
        if local.len() != len || (len != 0 && local.as_ptr() != start) {
            return Err(capacity);
        }
        Ok(Mirror {
            local,
            mirrored: &mut self.mirrored,
            publish: None,
        })
    }
}

/// One admission retains the view's identity and the owner's dirty flag.
/// Dropping it cannot acknowledge pending writes or acquire a detach key.
#[must_use]
pub struct BoundMirror<'a, S, P = ()> {
    payer: P,
    id: MirrorId,
    access: Access,
    memory: &'a mut Option<MemoryId>,
    mirror: Mirror<'a, S>,
}

impl<'a, S: Copy> BoundMirror<'a, S> {
    /// Attach a payer only once. Every publication must retain it.
    pub const fn with_payer<P>(self, payer: P) -> BoundMirror<'a, S, P> {
        let Self {
            id,
            access,
            memory,
            mirror,
            payer: (),
        } = self;
        BoundMirror {
            id,
            access,
            memory,
            mirror,
            payer,
        }
    }
}

impl<S: Copy, P: MirrorPayer> BoundMirror<'_, S, P> {
    pub fn payer(&mut self) -> impl MirrorPayer {
        &mut self.payer
    }

    pub const fn id(&self) -> MirrorId {
        self.id
    }

    pub const fn byte_length(&self) -> usize {
        self.mirror.byte_length()
    }

    /// A protected private buffer has already issued a plain service key.
    pub const fn host_only(&self) -> bool {
        matches!(self.access, Access::HostOnly)
    }

    pub const fn shared(&self) -> bool {
        matches!(self.access, Access::Shared)
    }
}

#[must_use]
pub enum Publication<'a, S, P = ()> {
    Clean(Acknowledgment<'a, S, P>),
    Dirty(Writeback<'a, S, P>),
}

/// A clean mirror can acknowledge a readable native prefix without editing it.
pub struct Acknowledgment<'a, S, P = ()>(Mirror<'a, S>, P);

impl<S: Copy, P: MirrorPayer> Acknowledgment<'_, S, P> {
    pub fn payer(&mut self) -> impl MirrorPayer {
        &mut self.1
    }

    pub fn confirm(mut self, source: &[u8]) -> Result<(), TransferError> {
        admit(&mut self.1)?;
        if source.len() != self.0.byte_length() {
            return Err(TransferError::Capacity);
        }
        self.0.acknowledge();
        Ok(())
    }
}

/// Dropping a pending write without a matching loan leaves it dirty.
pub struct Writeback<'a, S, P = ()>(Mirror<'a, S>, P);

impl<S: Copy, P: MirrorPayer> Writeback<'_, S, P> {
    pub fn payer(&mut self) -> impl MirrorPayer {
        &mut self.1
    }

    pub fn copy_to(mut self, target: &mut [u8]) -> Result<(), TransferError> {
        admit(&mut self.1)?;
        self.0.read(target).map_err(|_| TransferError::Capacity)
    }
}

enum Access {
    Private,
    HostOnly,
    Shared,
}

#[derive(Clone, Copy, Debug)]
pub enum TransferError {
    Stopped,
    Peer,
    Capacity,
}

/// A writable range in the owning buffer. Dropping it before exposing
/// mutable bytes preserves the mirror. A subrange cannot acknowledge writes.
pub struct LocalWrite<'a> {
    bytes: &'a mut [u8],
    mirrored: &'a mut Option<NonZeroU32>,
}

impl<'a> LocalWrite<'a> {
    pub fn narrow(self, range: Range<usize>) -> Result<Self, Capacity> {
        Ok(Self {
            bytes: self.bytes.get_mut(range).ok_or(Capacity)?,
            mirrored: self.mirrored,
        })
    }

    pub const fn byte_length(&self) -> usize {
        self.bytes.len()
    }

    pub const fn into_mut(self) -> &'a mut [u8] {
        if !self.bytes.is_empty() {
            *self.mirrored = None;
        }
        self.bytes
    }
}

/// One exclusive transfer on a trusted extension's fixed buffer. A new or
/// restored buffer requires a complete copy. Errors never acknowledge writes.
pub struct Mirror<'a, S = ()> {
    publish: Option<(&'a mut S, S)>,
    local: &'a mut [u8],
    mirrored: &'a mut Option<NonZeroU32>,
}

impl<'a> Mirror<'a> {
    /// Publish the owner's new shape only after a successful copy. The
    /// receiving peer cannot replace, extract or commit the shape itself.
    pub const fn stage<S>(self, publish: Option<(&'a mut S, S)>) -> Mirror<'a, S>
    where
        S: Copy,
    {
        Mirror {
            publish,
            local: self.local,
            mirrored: self.mirrored,
        }
    }
}

impl<S: Copy> Mirror<'_, S> {
    pub const fn byte_length(&self) -> usize {
        self.local.len()
    }

    /// A clean mirror should not request a tracked mutable memory view.
    pub const fn needs_read(&self) -> bool {
        self.mirrored.is_none()
    }

    /// Preserve native edits to a tracked peer when local bytes are clean.
    pub const fn read(self, external: &mut [u8]) -> Result<(), Capacity> {
        let dirty = self.needs_read();
        self.publish_to(external, dirty)
    }

    /// A prior acknowledgment cannot establish an untracked slice's contents.
    pub const fn copy_to(self, external: &mut [u8]) -> Result<(), Capacity> {
        self.publish_to(external, true)
    }

    const fn publish_to(self, external: &mut [u8], copy: bool) -> Result<(), Capacity> {
        if external.len() != self.local.len() {
            return Err(Capacity);
        }
        if copy {
            external.copy_from_slice(self.local);
        }
        self.acknowledge();
        Ok(())
    }

    /// Without a pairing the previous source may have changed. Only
    /// a complete transfer can establish a new clean baseline.
    pub const fn write(self, external: &[u8]) -> Result<(), Capacity> {
        if external.len() != self.local.len() {
            return Err(Capacity);
        }
        self.local.copy_from_slice(external);
        self.acknowledge();
        Ok(())
    }

    /// Apply a delta only when the bound peer still has our last writes.
    fn refresh(self, external: &[u8], modified: Range<usize>) -> Result<(), Capacity> {
        if self.needs_read() || external.len() != self.local.len() {
            return Err(Capacity);
        }
        let from = external.get(modified.clone()).ok_or(Capacity)?;
        let to = self.local.get_mut(modified).ok_or(Capacity)?;
        to.copy_from_slice(from);
        self.acknowledge();
        Ok(())
    }

    const fn acknowledge(self) {
        *self.mirrored = Some(CLEAN);
        if let Some((shape, next)) = self.publish {
            *shape = next;
        }
    }
}

/// A pairing belongs to exactly one slice. A host with several banks
/// must start a new pairing when it switches storage, even at equal length.
pub struct HostMirror<'a> {
    bytes: &'a mut [u8],
    last: Option<NonZeroU32>,
}

impl<'a> HostMirror<'a> {
    pub const fn new(bytes: &'a mut [u8]) -> Self {
        Self { bytes, last: None }
    }

    pub const fn read(&self) -> &[u8] {
        self.bytes
    }

    /// Local edits invalidate the incremental copy, not guest memory.
    pub const fn write(&mut self) -> &mut [u8] {
        self.last = None;
        self.bytes
    }

    /// Local changes only. Another peer may have consumed pending Wasm writes.
    pub const fn needs_read(&self) -> bool {
        self.last.is_none()
    }
}

/// Only the fixed slice borrowed by a `HostMirror` can retain a receipt
/// for the last destination of this write log.
#[derive(Default)]
pub struct Pairing(Option<NonZeroU32>);

impl Pairing {
    pub fn refresh_host(
        &mut self,
        target: &mut HostMirror<'_>,
        external: &[u8],
        modified: Range<usize>,
    ) -> Result<(), Capacity> {
        static NEXT: AtomicU32 = AtomicU32::new(u32::MAX);
        if external.len() != target.bytes.len() {
            return Err(Capacity);
        }
        let source = external.get(modified.clone()).ok_or(Capacity)?;
        if self.0.is_some() && self.0 == target.last {
            target
                .bytes
                .get_mut(modified)
                .ok_or(Capacity)?
                .copy_from_slice(source);
            return Ok(());
        }
        target.bytes.copy_from_slice(external);
        // Exhaustion disables incremental copies without marking clean
        // destinations dirty. Reserve CLEAN for transfers without a receipt.
        self.0 = if external.is_empty() {
            None
        } else {
            NEXT.fetch_update(Relaxed, Relaxed, |n| {
                n.checked_sub(1).filter(|n| *n >= CLEAN.get())
            })
            .ok()
            .and_then(NonZeroU32::new)
        };
        target.last = Some(self.0.unwrap_or(CLEAN));
        Ok(())
    }
}

/// Host storage does not expose one consistent transfer extent.
#[derive(Debug)]
pub struct Capacity;

/// Construction and acknowledgment stay inside the two interpreters.
pub const fn private_mirror<'a, S>(
    id: MirrorId,
    host_only: bool,
    memory: &'a mut Option<MemoryId>,
    mirror: Mirror<'a, S>,
) -> BoundMirror<'a, S> {
    BoundMirror {
        id,
        access: if host_only {
            Access::HostOnly
        } else {
            Access::Private
        },
        memory,
        mirror,
        payer: (),
    }
}

pub const fn shared_mirror<'a, S>(
    id: MirrorId,
    memory: &'a mut Option<MemoryId>,
    mirror: Mirror<'a, S>,
) -> BoundMirror<'a, S> {
    BoundMirror {
        id,
        access: Access::Shared,
        memory,
        mirror,
        payer: (),
    }
}

fn admit(payer: &mut impl MirrorPayer) -> Result<(), TransferError> {
    if payer.stopped() {
        Err(TransferError::Stopped)
    } else {
        Ok(())
    }
}

/// Only the interpreters can issue a publication loan. Check the
/// receiving peer before requesting any native write access.
pub fn publication<S, P>(
    bound: BoundMirror<'_, S, P>,
    memory: MemoryId,
) -> Option<Publication<'_, S, P>>
where
    S: Copy,
{
    if *bound.memory != Some(memory) {
        return None;
    }
    if bound.mirror.needs_read() {
        Some(Publication::Dirty(Writeback(bound.mirror, bound.payer)))
    } else {
        Some(Publication::Clean(Acknowledgment(
            bound.mirror,
            bound.payer,
        )))
    }
}

pub fn transfer<S, P>(
    mut bound: BoundMirror<'_, S, P>,
    memory: MemoryId,
    action: MirrorTransfer<'_>,
) -> Result<Range<usize>, TransferError>
where
    S: Copy,
    P: MirrorPayer,
{
    admit(&mut bound.payer)?;
    match action {
        MirrorTransfer::Initialize(source)
            if !matches!(bound.access, Access::HostOnly) && bound.memory.is_none() =>
        {
            bound
                .mirror
                .write(source)
                .map_err(|_| TransferError::Capacity)?;
            *bound.memory = Some(memory);
            Ok(0..source.len())
        }
        MirrorTransfer::Refresh { source, modified }
            if *bound.memory == Some(memory) && !bound.mirror.needs_read() =>
        {
            bound
                .mirror
                .refresh(source, modified.clone())
                .map_err(|_| TransferError::Capacity)?;
            Ok(modified)
        }
        // Retrying a successful refresh can follow a local mirror
        // edit. With no visible native writes, keep that edit pending.
        MirrorTransfer::Refresh { source, modified }
            if *bound.memory == Some(memory)
                && source.len() == bound.byte_length()
                && modified.start == modified.end
                && modified.end <= source.len() =>
        {
            Ok(modified)
        }
        MirrorTransfer::Extend { suffix, previous }
            if bound.shared() && *bound.memory == Some(memory) =>
        {
            let len = bound.byte_length();
            let to = bound
                .mirror
                .local
                .get_mut(previous..)
                .filter(|bytes| bytes.len() == suffix.len())
                .ok_or(TransferError::Capacity)?;
            to.copy_from_slice(suffix);
            Ok(previous..len)
        }
        MirrorTransfer::Initialize(_)
        | MirrorTransfer::Refresh { .. }
        | MirrorTransfer::Extend { .. } => Err(TransferError::Peer),
    }
}

/// Untracked host transfers are possible only before native binding.
pub fn unbound<S>(bound: BoundMirror<'_, S>) -> Option<Mirror<'_, S>> {
    bound.memory.is_none().then_some(bound.mirror)
}
