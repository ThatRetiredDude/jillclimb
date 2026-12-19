//@ check-fail
//@ diagnostic-span: 5..59
use jillclimb_array_from::Parked;
pub fn renew(copy: Parked) -> Option<Parked> {
    Parked::new(copy.target(), copy.index(), copy.point())
    //~^ ERROR E0061
}
