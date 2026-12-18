var ok = false, log = "", raw = {};
var items = new Proxy(
  {},
  {
    get(t, k, r) {
      if (r !== items) throw 1;
      if (k === Symbol.asyncIterator) {
        log += "A";
        return null;
      }
      if (k === Symbol.iterator) {
        log += "I";
        return null;
      }
      if (k === "length") {
        log += "L";
        return 1;
      }
      if (k === "0") {
        log += "G";
        return Promise.resolve(42);
      }
      throw 2;
    },
  },
);
var dest = new Proxy(raw, {
  defineProperty(t, k, d) {
    if (k !== "0" || !d.writable) throw 3;
    log += "D";
    t[k] = d.value;
    return true;
  },
  set(t, k, v, r) {
    if (k !== "length" || r !== dest) throw 4;
    log += "S";
    t[k] = v;
    return true;
  },
  get(t, k, r) {
    if (k !== "then" || r !== dest) throw 5;
    log += "T";
    return undefined;
  },
});
function C(n) {
  if (n !== 1) throw 6;
  log += "C";
  return dest;
}
Array.fromAsync.call(C, items, v => {
  log += "M";
  return v + 1;
}).then(v => {
  ok = v === dest && raw[0] === 43 && raw.length === 1 && log === "AILCGMDST";
});
log === "AILCG" && !ok;
