//@ check-pass
pub fn scan() {
    use jillclimb_policy::Fault;
    let _ = jillclimb_collation::capacity(&[], &[], || Err(Fault::<core::convert::Infallible>::Cancelled));
}
