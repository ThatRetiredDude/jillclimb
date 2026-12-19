//@ check-fail
//@ diagnostic-span: 12..83
pub fn alias<J: jillclimb::ExtensionHost>(call: jillclimb::HostCall<'_, J>,
           memory: jillclimb::MemoryId) {
   let _ = call.alias_mirror(Some(1), 2, memory); let _ = call.return_argument(2);
   //~^ ERROR E0382
}
