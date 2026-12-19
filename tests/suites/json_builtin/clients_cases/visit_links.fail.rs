//@ check-fail
//@ diagnostic-span: 5..72
pub fn update(visit: &mut jillclimb_json_work::Visit) {
    let _: Option<jillclimb_json_work::OriginalIndex> = visit.parent();
    //~^ ERROR E0308
}
