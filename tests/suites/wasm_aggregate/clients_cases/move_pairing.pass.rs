//@ check-pass
use climb_buffer_bytes::Pairing;

pub fn logs(active: Pairing) -> [Pairing; 2] {
    [active, Pairing::default()]
}
