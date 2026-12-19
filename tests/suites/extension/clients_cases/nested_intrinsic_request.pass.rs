//@ check-pass
use jillclimb_extension::IntrinsicRequest;

fn receive<'a>(_: &'a (), _: IntrinsicRequest<'a>) {}

pub fn enter<'a>(scope: &'a (), held: IntrinsicRequest<'a>) {
    let nested = ();
    let _ = (&nested, scope);
    receive(scope, held);
}
