//! Links between provisional heap objects and their buffer storage.
#![no_std]

use jillclimb_heap::ObjectKind;

pub use jillclimb_heap::validate_buffer_links as validate;

/// Staging may admit these slots only if validation follows before publication.
pub const fn external(kind: ObjectKind) -> bool {
    matches!(
        kind,
        ObjectKind::ArrayBuffer(_) | ObjectKind::TypedArray { .. } | ObjectKind::DataView { .. }
    )
}
