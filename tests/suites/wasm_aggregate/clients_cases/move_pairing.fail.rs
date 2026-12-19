//@ check-fail
//@ diagnostic-span: 14..20
use climb_buffer_bytes::Pairing;

pub fn logs(active: Pairing) -> [Pairing; 2] {
    [active, active]
    //~^ ERROR E0382
}
