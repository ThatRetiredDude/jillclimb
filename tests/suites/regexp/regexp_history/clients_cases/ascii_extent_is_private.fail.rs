//@ check-fail
//@ diagnostic-span: 47..90
use jillclimb_regexp_record::{InlineSubject, Subject};
pub fn subject() -> Subject { Subject::Inline(InlineSubject { bytes: [255; 25], len: 26 }) }
//~^ ERROR E0451
