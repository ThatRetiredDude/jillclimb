//@ check-pass
pub fn write(out: &mut jillclimb_heap::UnitWriter<'_>) {
    let _ = out.push(65);
}
