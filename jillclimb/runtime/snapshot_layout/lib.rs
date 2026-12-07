//! Reconcile retained storage when a historical writer used different slot sizes.
#![no_std]

use core::error::Error;
use core::fmt;

// The producer's Rust layout can depend on both its compiler and host types.
// Never infer it from a guest length, a schema number or the receiving host.
macro_rules! stores {
    ($($kind:ident, $field:ident;)+) => {
        /// A typed element whose width contributes to retained memory.
        #[derive(Clone, Copy, Debug, Eq, PartialEq)]
        pub enum Store {
            $($kind,)+
        }

        /// Trusted producer element sizes in bytes, authenticated together
        /// with the checkpoint. Zero allows no elements of that kind.
        #[derive(Clone, Debug, Eq, PartialEq)]
        pub struct WriterLayout {
            $($field: usize,)+
        }

        impl WriterLayout {
            pub const fn empty() -> Self {
                Self { $($field: 0,)+ }
            }

            pub const fn set(&mut self, store: Store, width: usize) {
                match store {
                    $(Store::$kind => self.$field = width,)+
                }
            }

            pub const fn width(&self, store: Store) -> usize {
                match store {
                    $(Store::$kind => self.$field,)+
                }
            }
        }
    };
}

stores! {
    Heap, heap;
    Environment, environment;
    Programs, programs;
    Buffers, buffers;
    Jobs, jobs;
    Collections, collections;
    Frames, frames;
    Values, values;
}

/// Bounds original capacities before allocation and predicts the final
/// retained charge. The destination budget independently meters actual
/// storage, including temporary allocations and replacement peaks.
pub struct Ledger<'a> {
    layout: &'a WriterLayout,
    remaining: usize,
    retained: usize,
}

impl<'a> Ledger<'a> {
    pub const fn new(layout: &'a WriterLayout, original: usize) -> Self {
        Self {
            layout,
            remaining: original,
            retained: 0,
        }
    }

    /// The caller derives the new capacity from a checked migration rule.
    pub fn store<T>(
        &mut self,
        store: Store,
        old_count: usize,
        new_count: usize,
    ) -> Result<(), LayoutError> {
        self.store_with_bytes::<T>(store, old_count, new_count, 0)
    }

    /// Admit a typed store and an accompanying fixed-width buffer together.
    /// Both layouts retain exactly `fixed_bytes` in the companion buffer.
    pub fn store_with_bytes<T>(
        &mut self,
        store: Store,
        old_count: usize,
        new_count: usize,
        fixed_bytes: usize,
    ) -> Result<(), LayoutError> {
        let width = self.layout.width(store);
        if old_count != 0 && width == 0 {
            return Err(LayoutError::MissingWidth(store));
        }
        if new_count != 0 && size_of::<T>() == 0 {
            return Err(LayoutError::ZeroWidth(store));
        }
        let original = old_count
            .checked_mul(width)
            .and_then(|n| n.checked_add(fixed_bytes))
            .ok_or(LayoutError::SourceOverflow)?;
        let current = new_count
            .checked_mul(size_of::<T>())
            .and_then(|n| n.checked_add(fixed_bytes))
            .ok_or(LayoutError::TargetOverflow)?;
        self.bytes(original, current)
    }

    /// Packed bytes and fixed-width elements have host-independent sizes.
    /// Update neither counter unless both extents are representable.
    pub fn bytes(&mut self, original: usize, current: usize) -> Result<(), LayoutError> {
        let remaining = self
            .remaining
            .checked_sub(original)
            .ok_or(LayoutError::SourceExtent)?;
        let retained = self
            .retained
            .checked_add(current)
            .ok_or(LayoutError::TargetOverflow)?;
        self.remaining = remaining;
        self.retained = retained;
        Ok(())
    }

    /// Use the actual live memory charge after all scratch has been released.
    pub const fn reconcile(&self, actual: usize) -> Result<(), LayoutError> {
        if self.remaining != 0 {
            return Err(LayoutError::SourceExtent);
        }
        if self.retained != actual {
            return Err(LayoutError::TargetExtent);
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LayoutError {
    MissingWidth(Store),
    ZeroWidth(Store),
    SourceOverflow,
    TargetOverflow,
    SourceExtent,
    TargetExtent,
}

impl fmt::Display for LayoutError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingWidth(store) => write!(f, "missing historical {store:?} width"),
            Self::ZeroWidth(store) => write!(f, "empty destination {store:?} width"),
            Self::SourceOverflow => f.write_str("historical storage size overflow"),
            Self::TargetOverflow => f.write_str("migrated storage size overflow"),
            Self::SourceExtent => f.write_str("storage differs from historical memory charge"),
            Self::TargetExtent => f.write_str("storage differs from migrated memory charge"),
        }
    }
}

impl Error for LayoutError {}
