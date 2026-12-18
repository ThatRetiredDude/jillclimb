let g = child().global;
const target = new Proxy(g.Boolean.bind(null), {
  get() {
    return null;
  },
});
const box = Reflect.construct(Boolean, [17], target),
  key = Symbol.for("shared");
Object.getPrototypeOf(box) === g.Boolean.prototype && g.Boolean !== Boolean
  && Boolean.prototype.valueOf.call(box)
  && g.Boolean.prototype.valueOf.call(new Boolean(1))
  && g.Symbol !== Symbol && g.Symbol("shared") !== key
  && g.Symbol.for("shared") === key
  && g.Symbol.keyFor(key) === "shared" && typeof key === "symbol"
  && typeof Symbol.toPrimitive === "symbol"
  && g.Symbol.toPrimitive === Symbol.toPrimitive;
