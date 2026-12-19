//@ check-fail
//@ diagnostic-span: 5..32
use jillclimb_bytecode::AssemblyLayout;
use jillclimb_policy::Budget;
pub fn meter<'a>(mut plan: AssemblyLayout<'a>, other: &'a mut Budget) {
    plan.legacy_classes = true;
    //~^ ERROR E0616
}
