let trace = "";
const pattern = {
  toString() {
    trace += "s";
    return "a";
  },
};
function make(proto) {
  const rev = Proxy.revocable(Object.bind(null), {
    get(t, k) {
      if (k !== "prototype") throw 1;
      trace += "P";
      rev.revoke();
      return proto;
    },
  });
  return Reflect.construct(RegExp, [pattern], rev.proxy);
}
let rejected = false;
try {
  make(null);
} catch (e) {
  rejected = e instanceof TypeError;
}
const r = make(RegExp.prototype);
trace === "PPs" && rejected && r.test("a");
