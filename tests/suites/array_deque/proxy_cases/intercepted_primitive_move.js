let box, log = "", caught = false;
const marker = {};
Number.prototype.length = 100;
Object.setPrototypeOf(
  Number.prototype,
  new Proxy(
    {},
    {
      has(t, k) {
        log += "h" + k;
        if (k === "99") return true;
        throw marker;
      },
      get(t, k, r) {
        log += "g" + k;
        box = r;
        return r.valueOf();
      },
      set(t, k, v, r) {
        log += "s" + k;
        if (r !== box) throw 1;
        return Reflect.defineProperty(r, k, { value: v });
      },
    },
  ),
);
try {
  Array.prototype.unshift.call(7, 9);
} catch (e) {
  caught = e === marker;
}
caught && log === "h99g99s100h98" && box[100] === 7
  && Object.hasOwn(box, 100) && !Object.hasOwn(box, 0) && box.length === 100;
