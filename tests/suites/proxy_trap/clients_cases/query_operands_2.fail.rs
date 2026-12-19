//@ check-fail
//@ diagnostic-span: 39..48
use jillclimb_call::{OwnQuery,Source};
use jillclimb_value::{ObjectId,PropertyKey,Value};
pub fn attributes(target:ObjectId,key:PropertyKey,_raw:Value)->Source {
    Source::Own(OwnQuery::Attributes, _raw, key)
    //~^ ERROR E0308
}
