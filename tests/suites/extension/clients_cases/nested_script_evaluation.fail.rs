//@ check-fail
//@ diagnostic-span: 13..20
use jillclimb_extension::ScriptEvaluation;

fn receive<'a>(_: &'a (), _: ScriptEvaluation<'a>) {}

pub fn enter<'a>(scope: &'a (), held: ScriptEvaluation<'a>) {
    let nested = ();
    let _ = (&nested, scope);
    receive(&nested, held);
    //~^ ERROR E0597
}
