var a = new Uint8Array([6]), log = "", thrown = {};
var key = {
  toString() {
    log += "K";
    return "0";
  },
};
var v = {
  valueOf() {
    throw 1;
  },
};
function rejected(d) {
  try {
    Reflect.defineProperty(a, key, d);
  } catch (e) {
    if (e === thrown) log += "X";
    else if (e instanceof TypeError) log += "T";
    else throw e;
  }
}
rejected(null);
rejected({
  value: v,
  get: 1,
  get set() {
    throw thrown;
  },
});
rejected({
  value: v,
  get: undefined,
  get set() {
    throw thrown;
  },
});
rejected({ value: v, get: undefined, set: undefined });
log === "KTKTKXKT" && a[0] === 6;
