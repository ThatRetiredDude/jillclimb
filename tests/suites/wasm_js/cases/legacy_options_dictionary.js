const W = WebAssembly, bytes = new Uint8Array([0, 97, 115, 109, 1, 0, 0, 0]);
let log = "";
Object.defineProperty(legacy, "builtins", {
  get() {
    log += "b";
    return [];
  },
});
Object.defineProperty(legacy, "traceStack", {
  get() {
    log += "t";
    return false;
  },
});
const valid = W.validate(bytes, legacy);
const module = new W.Module(bytes, legacy);
const tag = new W.Tag({ parameters: [] });
const ex = new W.Exception(tag, [], legacy);
valid && module instanceof W.Module && ex.is(tag) && log === "bbt";
