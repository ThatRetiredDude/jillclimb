//@ check-fail
//@ diagnostic-span: 5..85
pub fn retire<J: jillclimb::ExtensionHost>(call: jillclimb::HostCall<'_, J>,
             memory: jillclimb::ObsoleteMirror<'_>, _address: jillclimb::MemoryId) {
    let _: Option<jillclimb::HostResult<'_, J>> = call.detach_bound(0, memory).ok();
    //~^ ERROR E0308
}
