let bytes = new Uint8Array([0, 97, 115, 109, 1, 0, 0, 0]), last;
for (let i = 0; i < 64; i++) last = new WebAssembly.Module(bytes);
for (let i = 0; i < 64; i++) new WebAssembly.Instance(last);
