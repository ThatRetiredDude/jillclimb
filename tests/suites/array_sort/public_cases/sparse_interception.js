const t = { length: 4, 0: 3, 1: undefined, 3: 2 };
let trace = "";
const p = new Proxy(t, {
  has(t, k) {
    trace += "h" + k;
    if (k === "3") t[3] = 1;
    return k in t;
  },
  get(t, k, r) {
    if (r !== p) throw 1;
    trace += "g" + k;
    return t[k];
  },
  set(t, k, v, r) {
    if (r !== p) throw 2;
    trace += "s" + k;
    t[k] = v;
    return true;
  },
  deleteProperty(t, k) {
    trace += "d" + k;
    return delete t[k];
  },
});
Reflect.get =
  Reflect.has =
  Reflect.set =
  Reflect.deleteProperty =
    function() {
      throw 3;
    };
Array.prototype.sort.call(p) === p
  && t[0] === 1 && t[1] === 3 && t[2] === undefined && (2 in t) && !(3 in t)
  && trace === "glengthh0g0h1g1h2h3g3s0s1s2d3";
