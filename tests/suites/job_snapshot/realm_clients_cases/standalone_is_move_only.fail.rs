//@ check-fail
//@ diagnostic-span: 5..46
use jillclimb_jobs::Requests;
pub fn transfer(queue:Requests)->Requests {
    let moved = queue; let _ = queue.count();
    //~^ ERROR E0382
    moved
}
