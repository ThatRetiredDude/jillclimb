//@ check-fail
//@ diagnostic-span: 34..39
use willclimb_task::{ElementCell, ElementItems, Error, Host, Registry, Task};
pub fn publish<H: Host>(rows: &mut Registry<H, ElementCell>, task: &mut Task<'_, H>, items: ElementItems<'_>) -> Result<(), Error> {
    let value = items.at(0)?;
    rows.publish_reference(task, value)
    //~^ ERROR E0308
}
