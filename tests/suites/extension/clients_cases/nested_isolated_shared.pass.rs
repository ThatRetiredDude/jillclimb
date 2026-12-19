//@ check-pass
use jillclimb_extension::{ExtensionHost, IsolatedShared};

fn receive<'a, H: ExtensionHost>(_: &'a (), _: IsolatedShared<'a, H>) {}

pub fn enter<'a, H: ExtensionHost>(scope: &'a (), held: IsolatedShared<'a, H>) {
    let nested = ();
    let _ = (&nested, scope);
    receive(scope, held);
}
