//@ check-fail
//@ diagnostic-span: 64..71
use willclimb_opcode::LaneOp;
pub fn run() {
    let _ = willclimb_numeric::lane(LaneOp::ExtractI8Unsigned, [0; 16], || todo!());
    //~^ ERROR E0308
}
