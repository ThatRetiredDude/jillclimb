//@ check-pass
pub fn alias<J: jillclimb::ExtensionHost>(call: jillclimb::HostCall<'_, J>,
           memory: jillclimb::MemoryId) {
   let _ = call.alias_mirror(Some(1), 2, memory);
}
