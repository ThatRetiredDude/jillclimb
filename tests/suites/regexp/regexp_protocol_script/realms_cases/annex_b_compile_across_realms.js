const F = create(), local = /(a)/y, foreign = new F.RegExp("(b)", "i");
const lc = RegExp.prototype.compile, fc = F.RegExp.prototype.compile;
local.lastIndex = 23;
foreign.lastIndex = 9;
const right = lc.call(foreign, "z", "gy");
const left = fc.call(local, "q", "iu");
let caught = false;
try {
  fc.call(new Proxy(local, {}), "x");
} catch (e) {
  caught = e instanceof F.TypeError && !(e instanceof TypeError);
}
caught && left === local && right === foreign
  && Object.getPrototypeOf(local) === RegExp.prototype
  && Object.getPrototypeOf(foreign) === F.RegExp.prototype
  && local.lastIndex === 0 && foreign.lastIndex === 0
  && local.flags === "iu" && foreign.flags === "gy"
  && local.test("Q") && foreign.test("z") && foreign.lastIndex === 1;
