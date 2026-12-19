//@ check-fail
//@ diagnostic-span: 5..32
use jillclimb_heap::ArgumentList;
pub fn forward(mut list: ArgumentList, other: ArgumentList) -> ArgumentList {
    list.index = other.index();
    //~^ ERROR E0616
    list
}
