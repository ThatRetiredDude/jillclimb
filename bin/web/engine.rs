//! The worker owns one session and copies only text and typed checkpoints.
#![forbid(unsafe_code)]

use jillclimb_web::Repl;
use wasm_bindgen::prelude::wasm_bindgen;

#[wasm_bindgen]
pub struct Session(Repl);

#[wasm_bindgen]
impl Session {
    #[wasm_bindgen(constructor)]
    pub fn new() -> Result<Self, String> {
        Repl::new().map(Self)
    }

    pub fn restore(checkpoint: &[u8]) -> Result<Self, String> {
        Repl::restore(checkpoint).map(Self)
    }

    /// Use only when the host knows the checkpoint came from the owned-storage v35 writer.
    pub fn restore_owned_v35(checkpoint: &[u8]) -> Result<Self, String> {
        Repl::restore_owned_v35(checkpoint).map(Self)
    }

    /// Use only when the host knows the checkpoint came from the owned-storage v37 writer.
    pub fn restore_owned_v37(checkpoint: &[u8]) -> Result<Self, String> {
        Repl::restore_owned_v37(checkpoint).map(Self)
    }

    pub fn save(&self) -> Result<Vec<u8>, String> {
        self.0.save()
    }

    pub fn run(&self, source: &str) -> Result<String, String> {
        Ok(self.0.run(source)?.to_string())
    }

    pub fn variables(&self) -> Result<String, String> {
        Ok(self.0.variables()?.to_string())
    }

    pub fn view(&self) -> Result<String, String> {
        self.0.view()
    }

    pub fn fuel(&self) -> Result<usize, String> {
        Ok(self.0.stats()?.0)
    }

    pub fn memory(&self) -> Result<usize, String> {
        Ok(self.0.stats()?.1)
    }
}
