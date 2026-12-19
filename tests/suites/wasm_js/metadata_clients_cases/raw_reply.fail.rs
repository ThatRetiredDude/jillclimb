//@ check-fail
//@ diagnostic-span: 19..36
use jillclimb_extension_metadata::{ChargedBytes, Reply};
pub fn reply<'a, 's, H: willclimb::Host>(bytes: ChargedBytes<'a, 's, H>, raw: &'a [u8]) -> Reply<'a, 's, H> {
    Reply::Copy { to: 3, bytes: raw }
    //~^ ERROR E0308
}
