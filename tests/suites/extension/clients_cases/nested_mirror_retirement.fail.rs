//@ check-fail
//@ diagnostic-span: 13..20
use jillclimb_extension::{ExtensionHost, MirrorRetirement};

fn receive<'a, H: ExtensionHost>(_: &'a (), _: MirrorRetirement<'a, H>) {}

pub fn enter<'a, H: ExtensionHost>(scope: &'a (), held: MirrorRetirement<'a, H>) {
    let nested = ();
    let _ = (&nested, scope);
    receive(&nested, held);
    //~^ ERROR E0597
}
