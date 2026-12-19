//@ check-fail
//@ diagnostic-span: 13..20
use jillclimb_extension::Forwarded;

fn receive<'a>(_: &'a (), _: Forwarded<'a>) {}

pub fn enter<'a>(scope: &'a (), held: Forwarded<'a>) {
    let nested = ();
    let _ = (&nested, scope);
    receive(&nested, held);
    //~^ ERROR E0597
}
