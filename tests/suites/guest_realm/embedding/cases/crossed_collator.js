const g = create(), h = create(), proto = Object.getPrototypeOf;
const target = h.Function("").bind(null);
let trace = "";
Object.defineProperty(target, "prototype", {
  get() {
    trace += "p";
    return 0;
  },
});
const options = {
  get numeric() {
    trace += "n";
    return true;
  },
};
const c = Reflect.construct(g.Intl.Collator, ["en", options], target);
const get =
  Object.getOwnPropertyDescriptor(Intl.Collator.prototype, "compare").get;
const cmp = get.call(c);
const y = {
  toString() {
    trace += "y";
    return "10";
  },
};
const result = cmp("2", y);
let correctError = false;
try {
  cmp(Symbol(), y);
} catch (e) {
  correctError = e instanceof TypeError;
}
const record = g.Intl.Collator.prototype.resolvedOptions.call(c);
trace === "pny" && result < 0 && correctError
  && proto(c) === h.Intl.Collator.prototype
  && cmp === c.compare && proto(cmp) === Function.prototype
  && proto(record) === g.Object.prototype
  && proto(c.resolvedOptions()) === h.Object.prototype;
