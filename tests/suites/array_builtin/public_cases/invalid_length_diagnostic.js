const range = RangeError;
const a = [5, 6],
  message = "array length must be an integer from 0 to 4,294,967,295";
globalThis.RangeError = () => {
  throw 1;
};
let calls = 0, last;
const value = {
  [Symbol.toPrimitive](hint) {
    if (hint !== "number") throw 2;
    return ++calls;
  },
};
function rejects(change) {
  try {
    change();
    return false;
  } catch (e) {
    const d = Object.getOwnPropertyDescriptor(e, "message");
    if (
      Object.getPrototypeOf(e) !== range.prototype || e === last || !d
      || d.value !== message || !d.writable || d.enumerable || !d.configurable
    )
      return false;
    last = e;
    return a.length === 2 && a[1] === 6;
  }
}
let ok = rejects(() => {
  a.length = "private input";
})
  && rejects(() => Reflect.set({}, "length", value, a)) && calls === 2
  && rejects(() =>
    Object.defineProperty(a, "length", { value: 1.5, writable: false })
  )
  && rejects(() =>
    Reflect.defineProperty(new Proxy(a, {}), "length", { value: 2 ** 32 })
  );
a.length = -0;
ok && a.length === 0 && !(1 in a);
