//@ check-fail
//@ diagnostic-span: 16..55
use willclimb::Mirror;
pub fn swap<'a>(left: &mut Mirror<'a>, right: &mut Mirror<'a>) {
    core::mem::swap(&mut left.bytes, &mut right.bytes);
    //~^ ERROR E0616
    //~| ERROR E0616
}
