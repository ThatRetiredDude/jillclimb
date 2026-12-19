//@ check-pass
use jillclimb_json_output::Key;
pub fn key(id: jillclimb_value::StringId) -> Key { Key::Name(id) }
