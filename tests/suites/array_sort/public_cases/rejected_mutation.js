let trace = "", marker = {};
const target = [2, 1, ,];
const traps = {
  set(t, k, v) {
    trace += "s" + k;
    if (k === "1") return false;
    t[k] = v;
    return true;
  },
  deleteProperty(t, k) {
    trace += "d" + k;
    throw marker;
  },
};
const p = new Proxy(target, traps);
try {
  Array.prototype.sort.call(p);
} catch (e) {
  if (e instanceof TypeError && target[0] === 1 && target[1] === 1)
    trace += "t";
}
target[0] = 3;
delete traps.set;
try {
  Array.prototype.sort.call(p);
} catch (e) {
  if (e === marker && target[0] === 1 && target[1] === 3) trace += "x";
}
trace === "s0s1td2x";
