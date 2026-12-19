//@ check-fail
//@ diagnostic-span: 47..71
use core::convert::Infallible;
use jillclimb_number_options::Service;
pub fn service() -> Service<(), Infallible> { Service::PluralRules(()) }
//~^ ERROR E0308
