//@ check-fail
//@ diagnostic-span: 10..19
use jillclimb_extension::{ExtensionHost, NativeCall};
use jillclimb_value::{ObjectId, Value};

async fn emit<H: ExtensionHost>(mut call: NativeCall<'_, H>, old: ObjectId) {
    let array = call.array().await.unwrap();
    call.push(&old, Value::Null).await.unwrap();
    //~^ ERROR E0308
    let _ = (array.finish(&mut call), old);
}
