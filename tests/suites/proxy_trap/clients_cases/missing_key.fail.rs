//@ check-fail
//@ diagnostic-span: 5..29
use jillclimb_proxy_trap::{Reflect, ReflectKey};
pub fn request(key: ReflectKey) -> Reflect {
    Reflect::Get { receiver: None }
    //~^ ERROR E0063
}
