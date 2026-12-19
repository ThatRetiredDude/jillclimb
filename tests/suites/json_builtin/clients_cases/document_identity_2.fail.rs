//@ check-fail
//@ diagnostic-span: 32..43
use jillclimb_json_work::{Document, JsonHost, Work};
pub fn visit<H: JsonHost>(work: &Work<H>, doc: Document) {
    let _ = work.original(doc, doc.start());
    //~^ ERROR E0308
}
