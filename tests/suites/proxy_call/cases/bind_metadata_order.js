const parent = {};
const receiver = {};
const getParent = Reflect.getPrototypeOf;
Reflect.get =
  Reflect.getPrototypeOf =
  Reflect.getOwnPropertyDescriptor =
    () => {
      throw 1;
    };
let trace = "", present = true;
function f(x) {
  return this === receiver && x === 23;
}
const p = new Proxy(f, {
  getPrototypeOf(t) {
    if (t !== f) throw 2;
    trace += "P";
    return parent;
  },
  getOwnPropertyDescriptor(t, k) {
    if (t !== f || k !== "length") throw 3;
    trace += "H";
    if (present) return { value: 99, configurable: true };
  },
  get(t, k, r) {
    if (t !== f || r !== p) throw 4;
    if (k === "length") {
      trace += "L";
      return 5.9;
    }
    if (k === "name") {
      trace += "N";
      return "trap";
    }
    throw 5;
  },
});
const bind = Function.prototype.bind;
const first = bind.call(p, receiver, 23);
if (
  getParent(first) !== parent || first.length !== 4
  || first.name !== "bound trap"
) throw 6;
present = false;
const second = bind.call(p, receiver, 23);
getParent(second) === parent && second.length === 0 && first() && second()
  && trace === "PHLNPHN";
