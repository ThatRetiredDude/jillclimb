//! Direction and identity guarantees at the memory transfer boundary.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// Downloading bytes cannot accidentally change the native memory.
#[test]
fn refresh_is_read_only() {
    check(
        "use willclimb::MirrorTransfer;
         pub fn refresh(transfer: MirrorTransfer<'_>) {
             if let MirrorTransfer::Refresh { source, .. } = transfer {
                 let _ = source.first();
             }
         }",
        "source.first()",
        "source.first_mut()",
        "E0596",
    );
}

/// The external backing store identity cannot stand in for a native address.
#[test]
fn identities_are_distinct() {
    check(
        "use willclimb::{MemoryId, MirrorId};
         pub fn address(native: MemoryId, _external: MirrorId) -> MemoryId { native }",
        "{ native }",
        "{ _external }",
        "E0308",
    );
}

/// A caller cannot retarget a checked view to another owner.
#[test]
fn mirror_owner_is_private() {
    check(
        "pub fn inspect(id: &mut willclimb::MirrorId) { let _ = id.owner(); }",
        "let _ = id.owner()",
        "id.owner = id.view()",
        "E0616",
    );
}
