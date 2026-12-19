const global = new WebAssembly.Global(descriptor, 7);
global.value = 42;
global.value === 42;
