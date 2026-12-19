//@ check-fail
//@ diagnostic-span: 5..32
use climb_byte_location::Location;
use willclimb::module::Control;
pub fn seal(bytes: &[u8], _rows: &[(usize, Control)]) -> Location {
    Location::of(&_rows, _rows)
    //~^ ERROR E0308
}
