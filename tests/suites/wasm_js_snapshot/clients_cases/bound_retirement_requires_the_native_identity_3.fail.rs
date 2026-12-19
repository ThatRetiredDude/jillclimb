//@ check-fail
//@ diagnostic-span: 31..56
pub fn retire<J: jillclimb::ExtensionHost>(call: jillclimb::HostCall<'_, J>,
             memory: jillclimb::ObsoleteMirror<'_>, _address: jillclimb::MemoryId) {
    let _ = call.detach_bound(0, jillclimb::MemoryId(0));
    //~^ ERROR E0423
}
