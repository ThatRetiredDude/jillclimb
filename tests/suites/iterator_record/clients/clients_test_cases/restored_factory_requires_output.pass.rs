//@ check-pass
use jillclimb_array_from::Parked;
pub fn renew(copy: Parked) -> Option<Parked> {
    Parked::new(copy.target(), copy.index(), copy.point(), copy.output())
}
