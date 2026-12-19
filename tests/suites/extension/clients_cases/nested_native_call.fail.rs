//@ check-fail
//@ diagnostic-span: 13..20
use jillclimb_extension::{ExtensionHost, NativeCall};

fn receive<'a, H: ExtensionHost>(_: &'a (), _: NativeCall<'a, H>) {}

pub fn enter<'a, H: ExtensionHost>(scope: &'a (), held: NativeCall<'a, H>) {
    let nested = ();
    let _ = (&nested, scope);
    receive(&nested, held);
    //~^ ERROR E0597
}
