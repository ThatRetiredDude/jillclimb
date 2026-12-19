var memory = new WebAssembly.Memory({ initial: 1 });
var old = new Uint8Array(memory.buffer);
old[0] = 19;
