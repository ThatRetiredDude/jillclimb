//@ check-fail
//@ diagnostic-span: 81..119
pub fn scan() {
    use jillclimb_policy::Fault;
    let _ = jillclimb_collation::compare(Default::default(), &[], &[], &mut [], || Err(Fault::<[u8; 2048]>::Cancelled));
    //~^ ERROR E0308
}
