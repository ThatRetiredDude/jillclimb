//@ check-fail
//@ diagnostic-span: 5..50
use jillclimb_segment::{Granularity, Segmenter};
pub fn scan() -> Result<bool, ()> {
    let step = || Ok::<_, ()>(());
    let mut input = [65, 66];
    let mut scan = Segmenter::new(Granularity::Grapheme).scan(&input);
    scan.next_segment(step)?;
    input = [0xd83d, 0xde00]; Ok(scan.at_boundary(1, step)?.is_some())
    //~^ ERROR E0506
}
