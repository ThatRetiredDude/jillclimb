//@ check-fail
//@ diagnostic-span: 46..82
use jillclimb::ObjectHandle;
pub fn hold(v: ObjectHandle) -> ObjectHandle { ObjectHandle { id: v.id(), ..v } }
//~^ ERROR E0451
