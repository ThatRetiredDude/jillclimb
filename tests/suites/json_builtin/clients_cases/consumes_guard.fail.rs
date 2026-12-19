//@ check-fail
//@ diagnostic-span: 5..54
use jillclimb_json_work::{Guard, JsonHost};
pub fn park<H: JsonHost>(guard: Guard<'_, H>) {
    let _ = guard.suspend(); let _ = guard.suspend();
    //~^ ERROR E0382
}
