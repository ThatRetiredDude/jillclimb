//@ check-fail
//@ diagnostic-span: 13..20
use jillclimb_extension::IntrinsicRequest;

fn receive<'a>(_: &'a (), _: IntrinsicRequest<'a>) {}

pub fn enter<'a>(scope: &'a (), held: IntrinsicRequest<'a>) {
    let nested = ();
    let _ = (&nested, scope);
    receive(&nested, held);
    //~^ ERROR E0597
}
