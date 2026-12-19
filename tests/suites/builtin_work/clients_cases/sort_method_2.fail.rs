//@ check-fail
//@ diagnostic-span: 56..99
use jillclimb_builtin_work::Method;
use jillclimb_intrinsic::SortMethod;
pub fn select() -> [Method; 2] {
    [Method::Sort(SortMethod::Sort), Method::TypedSort(jillclimb_intrinsic::TypedArrayMethod::Join)]
    //~^ ERROR E0308
}
