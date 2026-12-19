//@ check-fail
//@ diagnostic-span: 17..74
use jillclimb_bytecode::{Builder, CodeHost, Forward, Instruction, Register};
pub fn jump<H: CodeHost>(builder: &mut Builder<H>) {
    builder.writer(|mut writer| {
        let ret = Instruction::Return { src: Register(0) };
        let Ok(site) = writer.forward(Forward::Jump) else { return };
        let Ok(end) = writer.emit(ret) else { return };
        let _ = writer.patch(site, end); let _ = builder.patch(end, end);
        //~^ ERROR E0599
    });
}
