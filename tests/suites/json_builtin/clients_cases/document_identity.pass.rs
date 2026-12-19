//@ check-pass
use jillclimb_json_work::{Document, JsonHost, Work};
pub fn visit<H: JsonHost>(work: &Work<H>, doc: Document) {
    let _ = work.original(doc, doc.root());
}
