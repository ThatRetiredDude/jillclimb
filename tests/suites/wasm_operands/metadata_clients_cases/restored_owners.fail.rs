//@ check-fail
//@ diagnostic-span: 5..47
use jillclimb_extension_snapshot::{Modules, Restored, SavedBinding};
pub fn move_pair<'a, H: Modules>(a: &mut Restored<'a, H, SavedBinding>, b: &mut Restored<'a, H, SavedBinding>) {
    let _ = (&mut a.store, &mut a.catalog, b);
    //~^ ERROR E0616
    //~| ERROR E0616
}
