//@ check-pass
use willclimb::Mirror;
pub fn swap<'a>(left: &mut Mirror<'a>, right: &mut Mirror<'a>) {
    core::mem::swap(left, right);
}
