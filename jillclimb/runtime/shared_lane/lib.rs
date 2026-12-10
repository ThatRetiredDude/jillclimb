//! Sequentially consistent accesses of an agent cluster's shared bytes.
#![no_std]

use core::ops::Range;
use core::sync::atomic::{AtomicU64, Ordering::SeqCst};

use jillclimb_policy::{Budget, Cancellation, Resource, Stop};

/// A nonempty byte range contained in one atomic word. All widths and
/// ordinary guest accesses use the same underlying Rust atomics.
#[derive(Clone, Copy)]
pub struct Lane<'a> {
    word: &'a AtomicU64,
    mask: u64,
    shift: u32,
}

impl<'a> Lane<'a> {
    /// Check the physical range. The caller also checks the grant and
    /// live byte length. Unaligned `DataView` accesses may need two lanes.
    pub fn at(words: &'a [AtomicU64], range: Range<usize>) -> Option<Self> {
        let width = range.end.checked_sub(range.start)?;
        let unused = 8_usize.checked_sub(width)?;
        let offset = range.start & 7;
        if width == 0 || offset > unused {
            return None;
        }
        let word = words.get(range.start >> 3)?;
        let shift = u32::try_from(offset << 3).ok()?;
        let mask = (u64::MAX >> (unused << 3)) << shift;
        Some(Self { word, mask, shift })
    }

    /// The bytes of a word have little-endian order on every host.
    pub fn load(self) -> u64 {
        self.extract(self.word.load(SeqCst))
    }

    /// Attempt exactly one update. A competing write to the same word
    /// can also cause failure. Callers must meter and resample on retry.
    pub fn try_replace(self, expected: u64, replacement: u64) -> bool {
        let previous = self.word.load(SeqCst);
        self.extract(previous) == expected
            && self
                .word
                .compare_exchange(previous, self.merge(previous, replacement), SeqCst, SeqCst)
                .is_ok()
    }

    /// Store low bits without losing changes to adjacent bytes, including
    /// bytes that a concurrent growth operation has just made visible.
    pub fn store(
        self,
        cancel: &impl Cancellation,
        budget: &mut Budget,
        bits: u64,
    ) -> Result<(), Stop> {
        if let Some(word) = self.word() {
            budget.poll(cancel)?;
            word.store(bits);
            return Ok(());
        }
        let mut previous = self.word.load(SeqCst);
        budget.poll(cancel)?;
        loop {
            let next = self.merge(previous, bits);
            match self.word.compare_exchange(previous, next, SeqCst, SeqCst) {
                Ok(_) => return Ok(()),
                Err(current) => previous = current,
            }
            budget.spend(cancel, Resource::Fuel, 1)?;
        }
    }

    /// Only an entire word admits an unconditional, infallible store.
    pub const fn word(self) -> Option<Word<'a>> {
        if self.mask == u64::MAX {
            Some(Word(self.word))
        } else {
            None
        }
    }

    // Lane::at bounds the shift to 0..=56 for both operations.
    const fn extract(self, bits: u64) -> u64 {
        (bits & self.mask).wrapping_shr(self.shift)
    }

    const fn merge(self, previous: u64, replacement: u64) -> u64 {
        (previous & !self.mask) | (replacement.wrapping_shl(self.shift) & self.mask)
    }
}

/// A whole-word write after all fallible checks.
pub struct Word<'a>(&'a AtomicU64);

impl Word<'_> {
    pub fn store(self, bits: u64) {
        self.0.store(bits, SeqCst);
    }
}
