//@ check-fail
//@ diagnostic-span: 37..68
use willclimb_opcode::LaneOp;
pub fn run() {
    let _ = willclimb_numeric::lane(willclimb_opcode::I8X16_SHUFFLE, 0.into(), || todo!());
    //~^ ERROR E0308
}
