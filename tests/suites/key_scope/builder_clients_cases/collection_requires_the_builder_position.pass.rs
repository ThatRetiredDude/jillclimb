//@ check-pass
pub fn capture(builder: jillclimb_heap::KeyBuilder) -> jillclimb_key_scope::Retained {
    jillclimb_key_scope::Retained::building(builder)
}
