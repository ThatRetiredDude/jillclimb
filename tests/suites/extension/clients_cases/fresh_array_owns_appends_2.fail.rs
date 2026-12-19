//@ check-fail
//@ diagnostic-span: 5..54
use jillclimb_extension::{ExtensionHost, NativeCall};
use jillclimb_value::{ObjectId, Value};

async fn emit<H: ExtensionHost>(mut call: NativeCall<'_, H>, old: ObjectId) {
    let array = call.array().await.unwrap();
    let _ = array.finish(&mut call); call.push(&array, Value::Null).await.unwrap();
    //~^ ERROR E0382
    let _ = (array.finish(&mut call), old);
}
