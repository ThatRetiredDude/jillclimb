//@ check-fail
//@ diagnostic-span: 19..49
use jillclimb::{ExtensionHost, NativeCall, ObjectId, Value};
use jillclimb_extension_operands::NativeType;
use jillclimb_extension_values as values;

pub async fn encode<J>(call: &mut NativeCall<'_, J>, ctx: ObjectId)
where
    J: ExtensionHost,
{
    let value = Value::Boolean(true);
    let _: Option<values::ImportStage<'_, '_, J>> = None;
    //~^ ERROR E0603
    let _ = values::encode(call, ctx, NativeType::EXTERN, value).await;
}
