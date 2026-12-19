//@ check-pass
use jillclimb_extension::PendingPromise;

fn receive<'a>(_: &'a (), _: PendingPromise<'a>) {}

pub fn enter<'a>(scope: &'a (), held: PendingPromise<'a>) {
    let nested = ();
    let _ = (&nested, scope);
    receive(scope, held);
}
