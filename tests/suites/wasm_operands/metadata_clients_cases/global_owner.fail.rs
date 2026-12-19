//@ check-fail
//@ diagnostic-span: 13..61
use jillclimb_extension_operands::native_global;
use willclimb::{Host, Store, GlobalEntry};
pub fn query<H: Host>(s: &Store<'_, H>, g: GlobalEntry) {
    let _ = native_global(s, s.global_type(g).unwrap().ty());
    //~^ ERROR E0308
}
