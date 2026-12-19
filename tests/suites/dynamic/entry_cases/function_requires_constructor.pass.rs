//@ check-pass
use jillclimb_dynamic::{DynamicCompiler, FunctionSource, Source};
pub async fn function<H: DynamicCompiler>(
    host: &H,
    budget: &mut jillclimb_policy::Budget,
    constructor: FunctionSource<'_>,
    _text: Source<'_>,
) -> Option<jillclimb_bytecode::FunctionId> {
    Some(constructor.compile(host, budget).await.ok()?.ok()?.entry)
}
