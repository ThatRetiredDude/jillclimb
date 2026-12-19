//@ check-pass
use jillclimb_proxy_trap::{Reflect, ReflectKey};
pub fn request(key: ReflectKey) -> Reflect {
    Reflect::Get { key, receiver: None }
}
