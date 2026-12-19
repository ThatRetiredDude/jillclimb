//@ check-fail
//@ diagnostic-span: 22..29
use jillclimb_value::ObjectId;
use jillclimb_view_access::{Uint8Receiver, WritableUint8};
pub fn target(checked: WritableUint8, branded: Uint8Receiver, raw: ObjectId)
    -> WritableUint8 { raw }
    //~^ ERROR E0308
