const tag = new WebAssembly.Tag({ parameters: ["externref"] });
const ref = {};
const exception = new WebAssembly.Exception(tag, [ref]);
let refused = false;
let coerced = false;
const index = {
  valueOf() {
    coerced = true;
    return 0;
  },
};
try {
  exception.getArg(tag, index);
} catch (error) {
  refused = error === null;
}
refused && !coerced && exception.getArg(tag, 0) === ref;
