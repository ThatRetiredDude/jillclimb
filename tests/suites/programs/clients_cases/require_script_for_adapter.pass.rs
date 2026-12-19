//@ check-pass
use jillclimb_bytecode::Program;
use jillclimb_programs::AdapterSource;

fn client<'a>(image: &'a Program<&'a [u8]>) -> AdapterSource<'a, &'a [u8]> {
    AdapterSource::new(image).unwrap()
}
