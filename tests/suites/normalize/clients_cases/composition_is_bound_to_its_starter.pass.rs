//@ check-pass
pub fn rewrite(point: &mut jillclimb_utf16::WrittenPoint<'_>) {
    let _ = point.replace('Å');
}
