//@ check-pass
use climb_byte_location::Location;
use willclimb::module::Control;
pub fn seal(bytes: &[u8], _rows: &[(usize, Control)]) -> Location {
    Location::of(&bytes, bytes)
}
