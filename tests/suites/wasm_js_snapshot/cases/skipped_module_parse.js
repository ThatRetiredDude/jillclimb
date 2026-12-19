// An existing catalog entry cannot make malformed bytes into a valid module.
const malformed = new Uint8Array();
let refused = false;
try {
  new WebAssembly.Module(malformed);
} catch (error) {
  refused = error === null;
}
let invalid = false;
try {
  new WebAssembly.Module(malformed);
} catch (error) {
  invalid = error instanceof WebAssembly.CompileError;
}
refused && invalid;
