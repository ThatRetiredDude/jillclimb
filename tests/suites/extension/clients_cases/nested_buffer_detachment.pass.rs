//@ check-pass
use jillclimb_extension::BufferDetachment;

fn receive<'a>(_: &'a (), _: BufferDetachment<'a>) {}

pub fn enter<'a>(scope: &'a (), held: BufferDetachment<'a>) {
    let nested = ();
    let _ = (&nested, scope);
    receive(scope, held);
}
