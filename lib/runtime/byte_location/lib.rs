//! Locate a published region of an exclusively owned executable image.
#![no_std]
#![forbid(unsafe_code)]

use core::marker::PhantomData;

/// Inline cells move with the buffer. External cells keep a fixed address.
/// Byte slices occupy at most `isize::MAX` bytes. Complementing inline
/// lengths distinguishes them from external lengths without consuming
/// an extra word. The host must still preserve the contents in place.
#[derive(PartialEq)]
pub struct Location {
    start: usize,
    extent: usize,
}

impl Location {
    pub fn of<B>(buffer: &B, bytes: &[u8]) -> Self {
        match Region::of(buffer, bytes) {
            Region::Inline(start) => Self {
                start,
                extent: !bytes.len(),
            },
            Region::External(start) => Self {
                start,
                extent: bytes.len(),
            },
        }
    }
}

enum Region {
    Inline(usize),
    External(usize),
}

impl Region {
    fn of<B, T>(buffer: &B, cells: &[T]) -> Self {
        if cells.is_empty() {
            return Self::Inline(0);
        }
        let start = cells.as_ptr().addr();
        if let Some(offset) = start.checked_sub(core::ptr::from_ref(buffer).addr())
            && offset < size_of::<B>()
        {
            return Self::Inline(offset);
        }
        Self::External(start)
    }
}

/// A location for a declaration whose external address is always even.
/// Inline offsets fit in isize because they lie within one Rust object.
/// This leaves one tag bit free so two indices fit in one Location.
pub struct AlignedLocation<T>(Option<core::num::NonZeroUsize>, PhantomData<fn() -> T>);

impl<T> AlignedLocation<T> {
    const INLINE: usize = 1;

    pub fn of<B>(buffer: &B, cells: &[T]) -> Option<Self> {
        if align_of::<T>() == 1 {
            return None;
        }
        let word = match Region::of(buffer, cells) {
            Region::Inline(offset) => (offset << 1) | Self::INLINE,
            Region::External(address) => address,
        };
        Some(Self(Some(core::num::NonZeroUsize::new(word)?), PhantomData))
    }

    /// Withdraw a publication without moving the still-charged allocation.
    /// Inline tags are odd and even external addresses are non-null, so
    /// an absent location cannot match a later view of either kind.
    pub const fn retire(&mut self) {
        self.0 = None;
    }
}

/// The identity of the storage does not depend on equality of its cells.
impl<T> PartialEq for AlignedLocation<T> {
    fn eq(&self, other: &Self) -> bool {
        self.0 == other.0
    }
}
