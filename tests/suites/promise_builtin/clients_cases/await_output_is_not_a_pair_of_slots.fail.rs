//@ check-fail
//@ diagnostic-span: 39..48
use jillclimb_heap::{Batch,HeapHost,PromiseFunctions};
use jillclimb_jobs::{AwaitOutput,Callbacks};
use jillclimb_value::ObjectId;
pub fn park<H:HeapHost>(functions:PromiseFunctions<'_,H>,batch:Batch<'_,H>,source:ObjectId,output:AwaitOutput,raw:Callbacks){
    let _=functions.await_pair(source,Some(raw));
    //~^ ERROR E0308
}
