//@ check-pass
use jillclimb_extension_snapshot::{Modules, Restored, SavedBinding};
pub fn move_pair<'a, H: Modules>(a: &mut Restored<'a, H, SavedBinding>, b: &mut Restored<'a, H, SavedBinding>) {
    core::mem::swap(a, b);
}
