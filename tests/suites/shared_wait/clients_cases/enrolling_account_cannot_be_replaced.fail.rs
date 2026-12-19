//@ check-fail
//@ diagnostic-span: 5..32
use jillclimb_shared_wait::Agent;
pub fn observe(local: &mut Agent<'_>, peer: &Agent<'_>) {
    local.payer = peer.payer();
    //~^ ERROR E0616
}
