const F = create(), ctor = F.RegExp, local = RegExp;
const desc = Object.getOwnPropertyDescriptor(ctor, "input");
local.input = "initial";
ctor.$_ = "other";
let trace = "";
const value = {
  [Symbol.toPrimitive](hint) {
    trace += hint;
    local.input = "local";
    ctor.$_ = "nested";
    return 23n;
  },
};
try {
  desc.get.call(local);
} catch (e) {
  if (e instanceof F.TypeError && !(e instanceof TypeError)) trace += "G";
}
try {
  desc.set.call(local, value);
} catch (e) {
  if (e instanceof F.TypeError && !(e instanceof TypeError)) trace += "S";
}
const saved = desc.get.call(ctor);
F.RegExp = null;
const done = desc.set.call(ctor, value);
saved === "other" && trace === "GSstring" && done === undefined
  && desc.get.call(ctor) === "23" && ctor.$_ === "23"
  && local.input === "local" && local.$_ === "local";
