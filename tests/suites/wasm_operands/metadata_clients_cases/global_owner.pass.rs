//@ check-pass
use jillclimb_extension_operands::native_global;
use willclimb::{Host, Store, GlobalEntry};
pub fn query<H: Host>(s: &Store<'_, H>, g: GlobalEntry) {
    let _ = native_global(s, g);
}
