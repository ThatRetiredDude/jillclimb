//@ check-pass
use jillclimb_json_work::Materialize;
pub fn visit(doc: &mut Materialize<'_>) {
    let token = doc.pending::<()>();
    drop(token);
    let _ = doc.pending::<()>();
}
