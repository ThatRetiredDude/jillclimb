const before = calls;
const first = new WebAssembly.Instance(module, imports);
before === 7 && first.exports.read() === 42 && calls === 8;
