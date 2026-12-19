const tag = new WebAssembly.Tag({ parameters: ["i32"] });
let iterations = 0;
let calls = 0;
const arg = {
  valueOf() {
    calls++;
    return 42;
  },
};
const payload = {
  [Symbol.iterator]() {
    iterations++;
    return [arg].values();
  },
};
let refused = false;
try {
  new WebAssembly.Exception(tag, payload);
} catch (error) {
  refused = error === null;
}
const unchanged = refused && iterations === 0 && calls === 0;
const retry = new WebAssembly.Exception(tag, payload);
unchanged && retry.getArg(tag, 0) === 42 && iterations === 1 && calls === 1;
