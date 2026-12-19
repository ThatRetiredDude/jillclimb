//@ check-fail
//@ diagnostic-span: 39..42
use jillclimb_bytecode::{Builder, CodeHost, Forward, Instruction, Register};
pub fn jump<H: CodeHost>(builder: &mut Builder<H>) {
    builder.writer(|mut writer| {
        let ret = Instruction::Return { src: Register(0) };
        let Ok(site) = writer.forward(ret) else { return };
        //~^ ERROR E0308
        let Ok(end) = writer.emit(ret) else { return };
        let _ = writer.patch(site, end);
    });
}
