//@ check-pass
pub fn scan() {
    use jillclimb_policy::Fault;
    let _ = jillclimb_collation::compare(Default::default(), &[], &[], &mut [], || Err(Fault::<core::convert::Infallible>::Cancelled));
}
