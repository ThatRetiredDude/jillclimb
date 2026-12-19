//@ check-pass
use jillclimb_extension::{ExtensionHost, HostCall};

fn receive<'a, H: ExtensionHost>(_: &'a (), _: HostCall<'a, H>) {}

pub fn enter<'a, H: ExtensionHost>(scope: &'a (), held: HostCall<'a, H>) {
    let nested = ();
    let _ = (&nested, scope);
    receive(scope, held);
}
