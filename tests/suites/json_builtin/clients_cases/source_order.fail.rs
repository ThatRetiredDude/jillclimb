//@ check-fail
//@ diagnostic-span: 5..46
use jillclimb_json_work::Materialize;
pub fn visit(doc: &mut Materialize<'_>) {
    let token = doc.pending::<()>();
    let _ = doc.pending::<()>(); drop(token);
    //~^ ERROR E0499
    let _ = doc.pending::<()>();
}
