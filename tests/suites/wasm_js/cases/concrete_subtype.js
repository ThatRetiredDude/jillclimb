const { accept } = new WebAssembly.Instance(mod).exports;
const { child, other } = new WebAssembly.Instance(mod).exports;
accept(child(), later);
count === 1 && rejects(() => accept(other(), later), TypeError) && count === 1;
