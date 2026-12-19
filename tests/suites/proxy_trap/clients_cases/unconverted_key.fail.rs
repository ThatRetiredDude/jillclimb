//@ check-fail
//@ diagnostic-span: 16..75
use jillclimb_proxy_trap::{Reflect, ReflectKey};
pub fn request(key: jillclimb_value::Value) -> Reflect { Reflect::Has(key) }
//~^ ERROR E0308
