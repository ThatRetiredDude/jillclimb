//@ check-fail
//@ diagnostic-span: 13..20
use jillclimb_extension::{ExtensionHost, SharedRequest};

fn receive<'a, H: ExtensionHost>(_: &'a (), _: SharedRequest<'a, H>) {}

pub fn enter<'a, H: ExtensionHost>(scope: &'a (), held: SharedRequest<'a, H>) {
    let nested = ();
    let _ = (&nested, scope);
    receive(&nested, held);
    //~^ ERROR E0597
}
