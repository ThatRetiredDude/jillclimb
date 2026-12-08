//! Account for historical and current retained storage independently.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::error::Error;

use jillclimb_snapshot_layout::{LayoutError, Ledger, Store, WriterLayout};

/// Widths belong to the exact element kind, even when the receiving host
/// stores several kinds in identically sized records.
#[test]
fn each_store_uses_its_own_width() {
    let stores = [
        Store::Heap,
        Store::Environment,
        Store::Programs,
        Store::Buffers,
        Store::Jobs,
        Store::Collections,
        Store::Frames,
        Store::Values,
    ];
    let mut layout = WriterLayout::empty();
    for (i, store) in stores.into_iter().enumerate() {
        layout.set(store, i + 1);
    }
    for (i, store) in stores.into_iter().enumerate() {
        let mut ledger = Ledger::new(&layout, 5 * (i + 1));
        ledger.store::<u16>(store, 5, 7).unwrap();
        ledger.reconcile(14).unwrap();
    }
}

/// Two original allocations may grow and shrink independently. Publication
/// requires both the full original charge and the exact new live extent.
#[test]
fn both_layouts_reconcile() {
    let mut layout = WriterLayout::empty();
    layout.set(Store::Heap, 72);
    layout.set(Store::Programs, 112);
    let mut ledger = Ledger::new(&layout, 287);
    ledger.store::<[u8; 136]>(Store::Heap, 2, 3).unwrap();
    ledger.store::<[u8; 96]>(Store::Programs, 1, 1).unwrap();
    assert_eq!(ledger.reconcile(504), Err(LayoutError::SourceExtent));
    assert_eq!(ledger.bytes(32, 7), Err(LayoutError::SourceExtent));
    ledger.bytes(31, 3).unwrap();
    assert_eq!(ledger.reconcile(506), Err(LayoutError::TargetExtent));
    assert_eq!(ledger.reconcile(508), Err(LayoutError::TargetExtent));
    ledger.reconcile(507).unwrap();
}

/// A missing old width never authorizes nonempty storage. Failed size
/// calculations and out-of-range source capacities leave the ledger intact.
#[test]
fn rejected_extents_are_atomic() {
    let mut layout = WriterLayout::empty();
    layout.set(Store::Values, 2);
    let mut ledger = Ledger::new(&layout, 2);
    ledger.store::<u8>(Store::Jobs, 0, 0).unwrap();
    assert_eq!(
        ledger.store::<u8>(Store::Jobs, 1, 1),
        Err(LayoutError::MissingWidth(Store::Jobs))
    );
    assert_eq!(
        ledger.store::<()>(Store::Values, 1, 1),
        Err(LayoutError::ZeroWidth(Store::Values))
    );
    assert_eq!(
        ledger.store::<u8>(Store::Values, usize::MAX, 1),
        Err(LayoutError::SourceOverflow)
    );
    assert_eq!(
        ledger.store::<u16>(Store::Values, 1, usize::MAX),
        Err(LayoutError::TargetOverflow)
    );
    ledger.bytes(1, usize::MAX).unwrap();
    assert_eq!(ledger.bytes(1, 1), Err(LayoutError::TargetOverflow));
    ledger.bytes(1, 0).unwrap();
    ledger.reconcile(usize::MAX).unwrap();
}

/// Adding retained string bytes to either layout can overflow even when
/// both slot products fit. Neither failure may spend the producer's balance.
#[test]
fn companion_bytes_are_checked_before_either_charge() {
    let mut layout = WriterLayout::empty();
    layout.set(Store::Heap, 1);
    let mut ledger = Ledger::new(&layout, 7);
    assert_eq!(
        ledger.store_with_bytes::<u32>(Store::Heap, usize::MAX, 1, 2),
        Err(LayoutError::SourceOverflow)
    );
    assert_eq!(
        ledger.store_with_bytes::<u32>(Store::Heap, 1, usize::MAX / 4, 4),
        Err(LayoutError::TargetOverflow)
    );
    assert_eq!(
        ledger.store_with_bytes::<u32>(Store::Heap, 4, 2, 4),
        Err(LayoutError::SourceExtent)
    );
    ledger
        .store_with_bytes::<u32>(Store::Heap, 3, 2, 4)
        .unwrap();
    ledger.reconcile(12).unwrap();
}

/// Diagnostic causes expose fixed labels without printing saved usage or
/// guest-controlled lengths.
#[test]
fn layout_diagnostics() {
    for (error, label) in [
        (
            LayoutError::MissingWidth(Store::Frames),
            "missing historical Frames width",
        ),
        (
            LayoutError::ZeroWidth(Store::Jobs),
            "empty destination Jobs width",
        ),
        (
            LayoutError::SourceOverflow,
            "historical storage size overflow",
        ),
        (
            LayoutError::TargetOverflow,
            "migrated storage size overflow",
        ),
        (
            LayoutError::SourceExtent,
            "storage differs from historical memory charge",
        ),
        (
            LayoutError::TargetExtent,
            "storage differs from migrated memory charge",
        ),
    ] {
        assert_eq!(error.to_string(), label);
        assert!(error.source().is_none());
    }
}
