//@ check-fail
//@ diagnostic-span: 42..62
use jillclimb_json_work::{Document, Guard, JsonHost};
pub fn start<H: JsonHost>(host: &H, guard: &mut Guard<'_, H>, doc: Document) {
    let (payer, mut heap, work) = guard.split_parse();
    let _ = work.root_visit(host, payer, &mut (*heap).batch(), doc);
    //~^ ERROR E0308
}
