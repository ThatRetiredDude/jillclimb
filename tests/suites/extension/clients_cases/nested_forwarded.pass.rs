//@ check-pass
use jillclimb_extension::Forwarded;

fn receive<'a>(_: &'a (), _: Forwarded<'a>) {}

pub fn enter<'a>(scope: &'a (), held: Forwarded<'a>) {
    let nested = ();
    let _ = (&nested, scope);
    receive(scope, held);
}
