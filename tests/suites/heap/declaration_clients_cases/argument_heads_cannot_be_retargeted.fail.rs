//@ check-fail
//@ diagnostic-span: 5..29
use jillclimb_heap::ArgumentList;
pub fn forward(mut list: ArgumentList, other: ArgumentList) -> ArgumentList {
    let _ = &mut list.owner;
    //~^ ERROR E0616
    list
}
