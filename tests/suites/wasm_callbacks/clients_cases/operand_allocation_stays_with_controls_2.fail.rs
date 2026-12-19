//@ check-fail
//@ diagnostic-span: 5..53
use willclimb_stack::Stack;
use willclimb_task::Host;
pub fn edit<H: Host>(a: &mut Stack<H>, b: &mut Stack<H>, task: &willclimb_task::Task<'_, H>) {
    core::mem::swap(a.values_mut(), b.values_mut());
    //~^ ERROR E0277
}
