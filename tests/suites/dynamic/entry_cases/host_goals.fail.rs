//@ check-fail
//@ diagnostic-span: 24..44
use jillclimb::{bytecode, CacheReader, CompileOptions, Policy, Runtime};
pub async fn input<H: Runtime, R: CacheReader>(js: &str, host: &H, policy: &Policy, reader: &mut R) {
    let options = CompileOptions::default();
    let raw = bytecode::CompileOptions { goal: bytecode::Goal::Eval, strict: true };
    let _ = jillclimb::parse(host, js, raw, policy).await;
    //~^ ERROR E0308
    let _ = jillclimb::compile(host, js, options, policy).await;
    let _ = jillclimb::import_cache(host, js, options, policy, reader).await;
}
