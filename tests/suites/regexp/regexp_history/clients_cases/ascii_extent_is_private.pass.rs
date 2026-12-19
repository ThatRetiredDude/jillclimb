//@ check-pass
use jillclimb_regexp_record::{InlineSubject, Subject};
pub fn subject() -> Subject { Subject::Inline(InlineSubject::default()) }
