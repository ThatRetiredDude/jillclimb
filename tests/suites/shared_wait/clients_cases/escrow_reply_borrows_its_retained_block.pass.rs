//@ check-pass
use jillclimb::{SharedMemory, SharedEscrow, SharedToken};

pub fn reply<'m>(memory: &'m SharedMemory<'m>, token: SharedToken) -> SharedEscrow<'m> {
    SharedEscrow::new(memory, token)
}
