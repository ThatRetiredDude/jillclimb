//@ check-fail
//@ diagnostic-span: 5..35
use jillclimb_bytecode::AssemblyLayout;
use jillclimb_policy::Budget;
pub fn meter<'a>(mut plan: AssemblyLayout<'a>, other: &'a mut Budget) {
    plan.layout.instructions = 42;
    //~^ ERROR E0616
}
