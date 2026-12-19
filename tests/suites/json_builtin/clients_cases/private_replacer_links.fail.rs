//@ check-fail
//@ diagnostic-span: 53..88
use jillclimb_json_work::{Edit, Key};
use jillclimb_json_output::ListedName;
pub fn entry(key: Key, _name: ListedName) -> Edit { Edit::Listed(key, _name, [None; 2]) }
//~^ ERROR E0599
