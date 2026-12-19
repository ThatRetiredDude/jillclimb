//@ check-fail
//@ diagnostic-span: 19..60
use jillclimb_builtin_work::Method;
use jillclimb_intrinsic::SortMethod;
pub fn select() -> [Method; 2] {
    [Method::Sort(jillclimb_intrinsic::ArrayMethod::Reverse), Method::TypedSort(SortMethod::ToSorted)]
    //~^ ERROR E0308
}
