//@ check-fail
//@ diagnostic-span: 5..80
use jillclimb::{SharedMemory, SharedEscrow, SharedToken};

pub fn reply<'m>(memory: &'m SharedMemory<'m>, token: SharedToken) -> SharedEscrow<'m> {
    let mut kept = SharedEscrow::new(memory, token); kept.memory = memory; kept
    //~^ ERROR E0616
}
