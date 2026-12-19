//@ check-pass
use willclimb_opcode::LaneOp;
pub fn run() {
    let _ = willclimb_numeric::lane(LaneOp::ExtractI8Unsigned, 0.into(), || todo!());
}
