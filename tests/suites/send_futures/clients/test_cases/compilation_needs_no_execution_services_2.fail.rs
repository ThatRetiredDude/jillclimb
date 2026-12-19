//@ check-fail
//@ diagnostic-span: 17..31
use core::convert::Infallible;
    use jillclimb::{CompileOptions, GrammarAccess, LowerAccess, ParseHost, Policy, compile};
    fn movable(_: impl Future + Send) {}
    fn build<H>(host: &H, policy: &Policy, src: &str)
    where
        H: ParseHost + LowerAccess<CodeError = <H as GrammarAccess>::GrammarError>,
    {
        movable(compile(host, src, CompileOptions::default(), policy));
        let _ = host.entropy();
        //~^ ERROR E0599
    }
fn granted<H: jillclimb::EntropyHost<Infallible>>(host: &H) { let _ = host.entropy(); }
