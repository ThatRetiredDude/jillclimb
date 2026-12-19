//@ check-fail
//@ diagnostic-span: 13..40
use jillclimb_parsed::{Input, LowerAccess};
use jillclimb_policy::Budget;

pub async fn lower<H: LowerAccess>(_other: &'static str, _host: &H, _budget: &mut Budget, input: Input<'_, H>) {
    let _ = input.lower(_host, _budget).await;
    //~^ ERROR E0061
}
