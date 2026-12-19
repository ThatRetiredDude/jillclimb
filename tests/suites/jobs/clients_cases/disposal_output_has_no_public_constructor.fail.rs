//@ check-fail
//@ diagnostic-span: 55..91
use jillclimb_promise_objects::DisposalOutput;
pub fn take(output: DisposalOutput) -> DisposalOutput { DisposalOutput(output.promise()) }
//~^ ERROR E0423
