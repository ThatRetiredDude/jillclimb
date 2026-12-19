//@ check-pass
use jillclimb_shared_wait::Agent;
pub fn observe(local: &mut Agent<'_>, peer: &Agent<'_>) {
    let _ = local.payer() == peer.payer();
}
