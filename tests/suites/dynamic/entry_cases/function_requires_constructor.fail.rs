//@ check-fail
//@ diagnostic-span: 10..61
use jillclimb_dynamic::{DynamicCompiler, FunctionSource, Source};
pub async fn function<H: DynamicCompiler>(
    host: &H,
    budget: &mut jillclimb_policy::Budget,
    constructor: FunctionSource<'_>,
    _text: Source<'_>,
) -> Option<jillclimb_bytecode::FunctionId> {
    Some(_text.compile(host, budget).await.ok()?.ok()?.entry)
    //~^ ERROR E0308
}
