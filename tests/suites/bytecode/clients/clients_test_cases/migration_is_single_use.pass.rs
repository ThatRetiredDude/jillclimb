//@ check-pass
use jillclimb_bytecode::AssemblyLayout;
pub fn images(first: AssemblyLayout<'_>, second: AssemblyLayout<'_>) {
    drop(first);
    drop(second);
}
