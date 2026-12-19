//@ check-fail
//@ diagnostic-span: 5..77
use jillclimb_parsed::{Input, LowerAccess};
use jillclimb_policy::Budget;

pub async fn lower<H: LowerAccess>(_other: &'static str, _host: &H, _budget: &mut Budget, input: Input<'_, H>) {
    let mut input = input; input.options = Default::default(); let _ = input.lower().await;
    //~^ ERROR E0616
}
