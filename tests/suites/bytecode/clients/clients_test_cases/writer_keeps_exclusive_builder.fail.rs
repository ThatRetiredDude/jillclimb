//@ check-fail
//@ diagnostic-span: 9..58
use jillclimb_bytecode::{Builder, CodeHost, Forward, Instruction, Register};
pub fn jump<H: CodeHost>(builder: &mut Builder<H>) {
    builder.writer(|mut writer| {
        let ret = Instruction::Return { src: Register(0) };
        let Ok(site) = writer.forward(Forward::Jump) else { return };
        let _: &mut Builder<H> = &mut writer; let Ok(end) = writer.emit(ret) else { return };
        //~^ ERROR E0308
        let _ = writer.patch(site, end);
    });
}
