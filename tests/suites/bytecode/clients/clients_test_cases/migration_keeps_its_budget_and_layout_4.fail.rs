//@ check-fail
//@ diagnostic-span: 5..43
use jillclimb_bytecode::AssemblyLayout;
use jillclimb_policy::Budget;
pub fn meter<'a>(mut plan: AssemblyLayout<'a>, other: &'a mut Budget) {
    core::mem::swap(plan.budget(), other);
    //~^ ERROR E0277
}
