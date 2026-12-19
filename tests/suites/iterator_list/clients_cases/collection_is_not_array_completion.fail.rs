//@ check-fail
//@ diagnostic-span: 62..74
use jillclimb_iterator_list::{Resume, ToArray};
pub fn complete(array: ToArray, _strings: Resume) -> ToArray { _strings }
//~^ ERROR E0308
