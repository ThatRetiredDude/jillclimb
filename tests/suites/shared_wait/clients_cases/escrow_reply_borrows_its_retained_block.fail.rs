//@ check-fail
//@ diagnostic-span: 5..10
use jillclimb::{SharedMemory, SharedEscrow, SharedToken};

pub fn reply<'m>(memory: &'m SharedMemory<'m>, token: SharedToken) -> SharedEscrow<'m> {
    token
    //~^ ERROR E0308
}
