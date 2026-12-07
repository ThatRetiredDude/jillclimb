//! Charged heap storage. The host supplies and owns each typed buffer.
#![no_std]
#![forbid(unsafe_code)]

use jillclimb_policy::{Budget, Fault, Host, Resource};

/// Keep the extent that passed `Reservation::extend_storage`. Neither
/// allocation accounting nor guest indices can grow with a later view.
pub struct Storage<B> {
    buffer: Option<B>,
    capacity: usize,
}

impl<B> Storage<B> {
    pub const fn empty() -> Self {
        Self {
            buffer: None,
            capacity: 0,
        }
    }

    /// The caller retains its memory reservation until publication.
    pub const fn accepted(buffer: B, capacity: usize) -> Self {
        Self {
            buffer: Some(buffer),
            capacity,
        }
    }

    pub const fn capacity(&self) -> usize {
        self.capacity
    }

    pub fn read<T, E>(&self) -> Result<&[T], Fault<E>>
    where
        B: AsRef<[T]>,
    {
        let items: &[T] = self.buffer.as_ref().map_or(&[], AsRef::as_ref);
        if items.len() != self.capacity {
            return Err(Fault::Capacity);
        }
        Ok(items)
    }

    pub fn write<T, E>(&mut self) -> Result<&mut [T], Fault<E>>
    where
        B: AsMut<[T]>,
    {
        let items: &mut [T] = self.buffer.as_mut().map_or(&mut [], AsMut::as_mut);
        if items.len() != self.capacity {
            return Err(Fault::Capacity);
        }
        Ok(items)
    }
}

/// Meter and copy a bounded prefix into pre-reserved, unpublished storage.
pub fn copy<H, T>(
    host: &H,
    budget: &mut Budget,
    source: &[T],
    target: &mut [T],
) -> Result<(), Fault<H::Error>>
where
    H: Host,
    T: Copy,
{
    let target = target.get_mut(..source.len()).ok_or(Fault::Capacity)?;
    for (src, dst) in source.chunks(256).zip(target.chunks_mut(256)) {
        budget.charge(host, Resource::Fuel, src.len())?;
        // Chunk lengths agree because the two complete slices have equal lengths.
        dst.copy_from_slice(src);
    }
    Ok(())
}
