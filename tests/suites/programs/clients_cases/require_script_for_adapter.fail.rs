//@ check-fail
//@ diagnostic-span: 5..10
use jillclimb_bytecode::Program;
use jillclimb_programs::AdapterSource;

fn client<'a>(image: &'a Program<&'a [u8]>) -> AdapterSource<'a, &'a [u8]> {
    image
    //~^ ERROR E0308
}
