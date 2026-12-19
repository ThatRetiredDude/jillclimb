//@ check-fail
//@ diagnostic-span: 36..60
pub fn capture(builder: jillclimb_heap::KeyBuilder) -> jillclimb_key_scope::Retained {
    jillclimb_key_scope::Retained::building(builder.keys())
    //~^ ERROR E0308
}
