const other = create();
const view = new Int32Array(new SharedArrayBuffer(4));
const early = Proxy.revocable(() => 0, {});
const late = Proxy.revocable(() => 0, {});
let trace = "";
function watch(wait) {
  const p = wait.value;
  p.then(x => {
    trace += x;
  });
  p.then(early.proxy).catch(e => {
    trace += Object.getPrototypeOf(e) === other.TypeError.prototype ? "F" : "?";
  });
  p.then(late.proxy).catch(e => {
    trace += Object.getPrototypeOf(e) === TypeError.prototype ? "L" : "?";
  });
  return wait.async && Object.getPrototypeOf(wait) === other.Object.prototype
    && Object.getPrototypeOf(p) === other.Promise.prototype;
}
const first = watch(other.Atomics.waitAsync(view, 0, 0));
const second = watch(other.Atomics.waitAsync(view, 0, 0, 1));
early.revoke();
first && second && Atomics.notify(view, 0, 1) === 1;
