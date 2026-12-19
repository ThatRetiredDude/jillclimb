//@ check-pass
use jillclimb_builtin_work::Method;
use jillclimb_intrinsic::SortMethod;
pub fn select() -> [Method; 2] {
    [Method::Sort(SortMethod::Sort), Method::TypedSort(SortMethod::ToSorted)]
}
