//@ check-fail
//@ diagnostic-span: 5..27
use willclimb_stack::Stack;
use willclimb_task::Host;
pub fn edit<H: Host>(a: &mut Stack<H>, b: &mut Stack<H>, task: &willclimb_task::Task<'_, H>) {
    let _ = &mut a.values;
    //~^ ERROR E0616
}
