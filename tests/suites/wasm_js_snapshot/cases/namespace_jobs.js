const W = WebAssembly, ctor = Promise, then = Promise.prototype.then;
const compiled = new W.Module(bytes), failure = {};
function poison() {
  throw failure;
}
Promise.resolve = Promise.reject = Promise.prototype.then = poison;
Object.defineProperty(Promise.prototype, "constructor", { get: poison });
Object.defineProperty(Promise, Symbol.species, { get: poison });
globalThis.Promise = Reflect.construct = poison;
let log = "";
function imports(name) {
  return {
    get js() {
      log += name;
      return { f: Math.abs };
    },
  };
}
const queued = W.instantiate(bytes, imports("q"));
const direct = W.instantiate(compiled, imports("d"));
const rejected = W.compile(bytes, {
  get builtins() {
    throw failure;
  },
});
bytes.fill(0);
if (!(queued instanceof ctor) || log !== "d") throw 1;
let pair, instance, reason;
function watch(p, ok, fail) {
  Object.defineProperty(p, "constructor", { value: undefined });
  then.call(p, ok, fail);
}
watch(queued, value => {
  pair = value;
});
watch(direct, value => {
  instance = value;
});
watch(rejected, undefined, value => {
  reason = value;
});
