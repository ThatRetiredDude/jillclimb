const F = create(), local = RegExp, other = F.RegExp;
const mixed = Reflect.construct(local, ["(x)"], other);
if (Object.getPrototypeOf(mixed) !== other.prototype) throw 1;
if (!/(P)/.test("P") || !new other("(F)").test("F")) throw 2;
if (mixed.exec("x")[1] !== "x" || local.$1 !== "P" || other.$1 !== "F") throw 3;
const m = local.prototype.exec.call(mixed, "x");
let invalid = false;
try {
  local.$1;
} catch (e) {
  invalid = e instanceof TypeError;
}
m instanceof Array && m[1] === "x" && invalid && other.$1 === "F"
  && /(r)/.test("r") && local.$1 === "r" && other.$1 === "F";
