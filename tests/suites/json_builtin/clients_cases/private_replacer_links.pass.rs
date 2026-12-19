//@ check-pass
use jillclimb_json_work::{Edit, Key};
use jillclimb_json_output::ListedName;
pub fn entry(key: Key, _name: ListedName) -> Edit { Edit::Key(key) }
