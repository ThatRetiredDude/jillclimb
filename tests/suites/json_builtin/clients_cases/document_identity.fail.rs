//@ check-fail
//@ diagnostic-span: 18..39
use jillclimb_json_work::{Document, JsonHost, Work};
pub fn visit<H: JsonHost>(work: &Work<H>, doc: Document) {
    let _ = work.original(doc.start(), doc.root());
    //~^ ERROR E0308
}
