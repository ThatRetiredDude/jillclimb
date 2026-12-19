//@ check-pass
use jillclimb_extension::ScriptEvaluation;

fn receive<'a>(_: &'a (), _: ScriptEvaluation<'a>) {}

pub fn enter<'a>(scope: &'a (), held: ScriptEvaluation<'a>) {
    let nested = ();
    let _ = (&nested, scope);
    receive(scope, held);
}
