//@ check-fail
//@ diagnostic-span: 5..16
use jillclimb_bytecode::AssemblyLayout;
pub fn images(first: AssemblyLayout<'_>, second: AssemblyLayout<'_>) {
    drop(first);
    drop(first);
    //~^ ERROR E0382
}
