//@ check-fail
//@ diagnostic-span: 5..38
use willclimb::module::Control;
pub fn finish(row: &mut Control, slot: usize, end: usize) {
    let link = row.edit(slot).unwrap();
    link.close(end); link.close(end);
    //~^ ERROR E0382
}
