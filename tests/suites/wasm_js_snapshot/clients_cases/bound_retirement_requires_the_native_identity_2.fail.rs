//@ check-fail
//@ diagnostic-span: 31..42
pub fn retire<J: jillclimb::ExtensionHost>(call: jillclimb::HostCall<'_, J>,
             memory: jillclimb::ObsoleteMirror<'_>, _address: jillclimb::MemoryId) {
    let _ = call.detach_bound(0, _address);
    //~^ ERROR E0308
}
