//@ check-fail
//@ diagnostic-span: 39..51
use jillclimb_call::{OwnQuery,Source};
use jillclimb_value::{ObjectId,PropertyKey,Value};
pub fn attributes(target:ObjectId,key:PropertyKey,_raw:Value)->Source {
    Source::Own(OwnQuery::Attributes, target, _raw)
    //~^ ERROR E0308
}
