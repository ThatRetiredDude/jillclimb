//@ check-pass
use core::convert::Infallible;
use jillclimb_number_options::Service;
pub fn service() -> Service<(), Infallible> { Service::NumberFormat(()) }
