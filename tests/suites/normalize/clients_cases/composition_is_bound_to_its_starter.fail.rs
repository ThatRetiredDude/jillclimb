//@ check-fail
//@ diagnostic-span: 13..34
pub fn rewrite(point: &mut jillclimb_utf16::WrittenPoint<'_>) {
    let _ = point.replace(1, 'Å');
    //~^ ERROR E0061
}
