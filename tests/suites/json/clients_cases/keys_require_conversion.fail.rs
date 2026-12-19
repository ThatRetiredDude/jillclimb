//@ check-fail
//@ diagnostic-span: 52..99
use jillclimb_json_output::Key;
pub fn key(id: jillclimb_value::StringId) -> Key { Key::Inline(jillclimb_value::Value::String(id)) }
//~^ ERROR E0308
