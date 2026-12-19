//@ check-fail
//@ diagnostic-span: 29..51
use jillclimb_intrinsic::TypedArrayMethod;
use jillclimb_typed_methods::Search;
pub fn search() -> Search { TypedArrayMethod::Fill }
//~^ ERROR E0308
