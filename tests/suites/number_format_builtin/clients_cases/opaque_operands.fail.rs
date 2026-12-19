//@ check-fail
//@ diagnostic-span: 30..51
use jillclimb_number_format_call::Resume;
pub fn keep(reply: Resume) { let _saved = reply.0; }
//~^ ERROR E0616
