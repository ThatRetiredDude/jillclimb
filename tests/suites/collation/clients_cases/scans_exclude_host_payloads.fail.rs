//@ check-fail
//@ diagnostic-span: 53..91
pub fn scan() {
    use jillclimb_policy::Fault;
    let _ = jillclimb_collation::capacity(&[], &[], || Err(Fault::<[u8; 2048]>::Cancelled));
    //~^ ERROR E0308
}
