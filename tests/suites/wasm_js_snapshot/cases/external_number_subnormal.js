var slot = new WebAssembly.Global({ value: "externref", mutable: true }, 1.5);
slot.value = Number.MIN_VALUE;
