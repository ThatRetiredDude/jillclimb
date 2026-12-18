async function f(a, b = 0) {}
async function* g() {}
const a = async () => 0, obj = { async m() {}, async *s() {} };
const parent = Object.getPrototypeOf;
const fp = parent(f), gp = parent(g);
let thrown = 0;
try {
  new f();
} catch (e) {
  if (e.name === "TypeError") ++thrown;
}
try {
  new obj.s();
} catch (e) {
  if (e.name === "TypeError") ++thrown;
}
thrown === 2 && f.length === 1 && f.name === "f" && obj.m.name === "m"
  && fp === parent(a) && fp === parent(obj.m)
  && parent(fp) === Function.prototype
  && !("prototype" in f) && !("prototype" in obj.m) && fp !== gp
  && gp === parent(obj.s) && gp.prototype === parent(g.prototype)
  && g.prototype !== obj.s.prototype && g.prototype.constructor === gp
  && fp.constructor.name === "AsyncFunction"
  && gp.constructor.name === "AsyncGeneratorFunction";
