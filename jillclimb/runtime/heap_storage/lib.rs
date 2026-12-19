//! Charged heap storage. The host supplies and owns each typed buffer.
#![no_std]

// A downstream crate can own a second element type even if it does not
// own AlignedLocation. It must not admit that type against the original
// location and memory charge.
#[expect(
    clippy::inline_modules,
    reason = "seal cell admission in this single-source crate"
)]
mod sealed {
    pub trait Cell<T> {}
    impl<T> Cell<T> for () {}
    impl<T> Cell<T> for super::AlignedLocation<T> {}
}

use core::error::Error;
use core::pin::pin;

use climb_byte_location::AlignedLocation;
use jillclimb_policy::{Account, Budget, Cancellation, Fault, Host, Reservation, Resource, Stop};

/// Check any persistent binding on the exact slice returned by the host.
pub trait Binding<T>: sealed::Cell<T> {
    fn accepts<B>(&self, buffer: &B, items: &[T]) -> bool;
}

impl<T> Binding<T> for () {
    fn accepts<B>(&self, _: &B, _: &[T]) -> bool {
        true
    }
}

impl<T> Binding<T> for AlignedLocation<T> {
    fn accepts<B>(&self, buffer: &B, items: &[T]) -> bool {
        Self::of(buffer, items).as_ref() == Some(self)
    }
}

/// Published heaps keep the location of each validated buffer. As with executable
/// code, the host must preserve the published contents in place.
pub type Bound<B, T> = Storage<B, (), AlignedLocation<T>>;

/// A live table that can grow or release charges across host calls. A
/// nonempty allocation always carries the account that acquired its buffer.
pub type Metered<B> = Storage<B, Account>;

/// A charged arena of aligned records. The cell type and the location of
/// the published records stay with their payer across host calls.
pub type BoundTable<B, T> = Storage<B, Account, AlignedLocation<T>>;

/// Keep the extent that passed `Reservation::extend_storage`. Neither
/// allocation accounting nor guest indices can grow with a later view.
pub struct Storage<B, P = (), L = ()> {
    buffer: Option<(B, P, L)>,
    capacity: usize,
}

impl<B, P, L> Storage<B, P, L> {
    pub const fn empty() -> Self {
        Self {
            buffer: None,
            capacity: 0,
        }
    }

    pub const fn capacity(&self) -> usize {
        self.capacity
    }

    pub fn read<T, E>(&self) -> Result<&[T], Fault<E>>
    where
        L: Binding<T>,
        B: AsRef<[T]>,
    {
        let Some((buffer, _, binding)) = &self.buffer else {
            return Ok(&[]);
        };
        let items = buffer.as_ref();
        if items.len() != self.capacity {
            return Err(Fault::Capacity);
        }
        if !binding.accepts(buffer, items) {
            return Err(Fault::InvalidState);
        }
        Ok(items)
    }

    pub fn write<T, E>(&mut self) -> Result<&mut [T], Fault<E>>
    where
        L: Binding<T>,
        B: AsRef<[T]> + AsMut<[T]>,
    {
        self.write_with(|| Ok(()))
    }

    fn write_with<T, E>(
        &mut self,
        between: impl FnOnce() -> Result<(), Fault<E>>,
    ) -> Result<&mut [T], Fault<E>>
    where
        L: Binding<T>,
        B: AsRef<[T]> + AsMut<[T]>,
    {
        // A host can return a different, equally long mutable slice after
        // admission. Compare current views so moving inline storage stays valid.
        let start = self.read()?.as_ptr();
        between()?;
        let items: &mut [T] = self
            .buffer
            .as_mut()
            .map_or(&mut [], |(buffer, _, _)| buffer.as_mut());
        if items.len() != self.capacity {
            return Err(Fault::Capacity);
        }
        if !items.is_empty() && items.as_ptr() != start {
            return Err(Fault::InvalidState);
        }
        Ok(items)
    }
}

impl<B, L> Storage<B, (), L> {
    /// Copy a published prefix into its replacement. Recheck both views
    /// after the storage service has returned. Keep the new buffer unpublished
    /// until every copy and the final cancellation check succeed.
    pub async fn copy_prefix_from<T, H>(
        &mut self,
        host: &H,
        guard: &mut Reservation<'_>,
        source: &Self,
        used: usize,
    ) -> Result<(), Fault<H::Error>>
    where
        T: Copy,
        H: Host,
        L: Binding<T>,
        B: AsRef<[T]> + AsMut<[T]>,
    {
        guard.poll(host).map_err(Stop::fault)?;
        let items = source.read();
        guard.poll(host).map_err(Stop::fault)?;
        let prefix = items?.get(..used).ok_or(Fault::Capacity)?;
        let target = self
            .write_reserved(host, guard)?
            .get_mut(..used)
            .ok_or(Fault::Capacity)?;
        copy_funded(host, guard, prefix, target).await
    }

    /// An external reservation can cover both a live buffer and its spare.
    /// Observe the stop from each provider view before making another call.
    pub fn write_reserved<T, E>(
        &mut self,
        host: &impl Cancellation,
        guard: &mut Reservation<'_>,
    ) -> Result<&mut [T], Fault<E>>
    where
        L: Binding<T>,
        B: AsRef<[T]> + AsMut<[T]>,
    {
        self.write_polled(|| guard.poll(host).map_err(Stop::fault))
    }

    /// The collector and reservations both observe cancellation between
    /// readable and writable loans, including a malformed last view.
    pub fn write_polled<T, E>(
        &mut self,
        mut poll: impl FnMut() -> Result<(), Fault<E>>,
    ) -> Result<&mut [T], Fault<E>>
    where
        L: Binding<T>,
        B: AsRef<[T]> + AsMut<[T]>,
    {
        poll()?;
        let items = self.write_with(&mut poll);
        poll()?;
        items
    }
}

impl<B> Storage<B> {
    /// The caller retains its memory reservation until publication.
    pub const fn accepted(buffer: B, capacity: usize) -> Self {
        Self {
            buffer: Some((buffer, (), ())),
            capacity,
        }
    }
}

impl<B: AsRef<[T]>, T> Bound<B, T> {
    /// Keep the capacity and allocation charged without lending their
    /// contents after an interrupted in-place rewrite.
    pub const fn retire(&mut self) {
        if let Some((_, (), location)) = &mut self.buffer {
            location.retire();
        }
    }

    pub fn bind<E>(
        host: &impl Cancellation,
        guard: &mut Reservation<'_>,
        buffer: B,
        capacity: usize,
    ) -> Result<Self, Fault<E>> {
        guard.poll(host).map_err(Stop::fault)?;
        let items = buffer.as_ref();
        guard.poll(host).map_err(Stop::fault)?;
        if items.len() != capacity {
            return Err(Fault::Capacity);
        }
        let location = AlignedLocation::of(&buffer, items).ok_or(Fault::InvalidState)?;
        Ok(Self {
            buffer: Some((buffer, (), location)),
            capacity,
        })
    }
}

impl<B> Metered<B> {
    pub async fn reserve<'a, H, F, T, E>(
        host: &H,
        budget: &'a mut Budget,
        capacity: usize,
        start: impl FnOnce() -> F + Send,
    ) -> Result<(Self, Reservation<'a>), Fault<E>>
    where
        H: Cancellation,
        E: Error + Send + 'static,
        F: Future<Output = Result<B, E>> + Send,
        B: AsRef<[T]> + AsMut<[T]>,
    {
        let (buffer, mut memory) = pin!(budget.storage(host, capacity, start)).await?;
        let slots = Self::funded(buffer, capacity, &mut memory)?;
        Ok((slots, memory))
    }

    pub async fn extend<H, F, T, E>(
        host: &H,
        memory: &mut Reservation<'_>,
        capacity: usize,
        start: impl FnOnce() -> F + Send,
    ) -> Result<Self, Fault<E>>
    where
        H: Cancellation,
        E: Error + Send + 'static,
        F: Future<Output = Result<B, E>> + Send,
        B: AsRef<[T]> + AsMut<[T]>,
    {
        let buffer = pin!(memory.extend_storage(host, capacity, start)).await?;
        Self::funded(buffer, capacity, memory)
    }

    fn funded<E>(
        buffer: B,
        capacity: usize,
        memory: &mut Reservation<'_>,
    ) -> Result<Self, Fault<E>> {
        let payer = memory.account().ok_or(Fault::Overflow)?;
        Ok(Self {
            buffer: Some((buffer, payer, ())),
            capacity,
        })
    }
}

impl<B, T> BoundTable<B, T>
where
    B: AsRef<[T]> + AsMut<[T]>,
{
    pub async fn reserve<'a, H, F, E>(
        host: &H,
        budget: &'a mut Budget,
        capacity: usize,
        start: impl FnOnce() -> F + Send,
    ) -> Result<(Self, Reservation<'a>), Fault<E>>
    where
        H: Cancellation,
        E: Error + Send + 'static,
        F: Future<Output = Result<B, E>> + Send,
    {
        let (buffer, mut memory) = pin!(budget.storage(host, capacity, start)).await?;
        let payer = memory.account().ok_or(Fault::Overflow)?;
        let slots = Bound::bind(host, &mut memory, buffer, capacity)?;
        let table = Self {
            buffer: slots
                .buffer
                .map(|(buffer, (), location)| (buffer, payer, location)),
            capacity,
        };
        Ok((table, memory))
    }
}

impl<B, L> Storage<B, Account, L> {
    pub fn payer(&self) -> Option<Account> {
        self.buffer.as_ref().map(|(_, payer, _)| *payer)
    }

    /// A mutable view may clear a stop raised by the readable view.
    /// Require the original payer across both halves of admission.
    pub fn write_funded<T, E>(
        &mut self,
        cancel: &impl Cancellation,
        budget: &mut Budget,
    ) -> Result<&mut [T], Fault<E>>
    where
        L: Binding<T>,
        B: AsRef<[T]> + AsMut<[T]>,
    {
        self.check_payer(budget)?;
        budget.poll(cancel).map_err(Stop::fault)?;
        let items = self.write_with(|| budget.poll(cancel).map_err(Stop::fault));
        budget.poll(cancel).map_err(Stop::fault)?;
        items
    }

    pub fn check_payer<E>(&self, budget: &Budget) -> Result<(), Fault<E>> {
        if let Some((_, payer, _)) = &self.buffer {
            payer.check(budget)?;
        }
        Ok(())
    }
}

/// Meter and copy a bounded prefix into pre-reserved, unpublished storage.
pub fn copy<T, E>(
    cancel: &impl Cancellation,
    budget: &mut Budget,
    source: &[T],
    target: &mut [T],
) -> Result<(), Fault<E>>
where
    T: Copy,
{
    let Some(target) = target.get_mut(..source.len()) else {
        return Err(Fault::Capacity);
    };
    for (src, dst) in source.chunks(256).zip(target.chunks_mut(256)) {
        if let Err(stop) = budget.spend(cancel, Resource::Fuel, src.len()) {
            return Err(stop.fault());
        }
        // Chunk lengths agree because the two complete slices have equal lengths.
        dst.copy_from_slice(src);
    }
    Ok(())
}

/// A long string or a growing heap can require copying the entire live
/// prefix. Keep both buffers charged and the remaining range across waits.
pub async fn copy_funded<H, T>(
    host: &H,
    budget: &mut Budget,
    source: &[T],
    target: &mut [T],
) -> Result<(), Fault<H::Error>>
where
    H: Host,
    T: Copy,
{
    if source.len() != target.len() {
        return Err(Fault::Capacity);
    }
    let mut rest = target;
    for from in source.chunks(256) {
        budget.charge_fuel(host, from.len()).await?;
        let (to, tail) = rest
            .split_at_mut_checked(from.len())
            .ok_or(Fault::Capacity)?;
        to.copy_from_slice(from);
        rest = tail;
    }
    Ok(())
}
