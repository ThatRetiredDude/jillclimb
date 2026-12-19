// A false success must not let a second instance grow the first one's memory.
let rejected = false;
try {
  new WebAssembly.Instance(image).exports.mem.grow(1);
} catch (error) {
  rejected = error === null;
}
const retry = new WebAssembly.Instance(image).exports.mem;
first.buffer.byteLength === 0 && retry !== first && retry.grow(1) === 0
  && rejected;
