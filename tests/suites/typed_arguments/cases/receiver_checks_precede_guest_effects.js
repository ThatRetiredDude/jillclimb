const b = new ArrayBuffer(4, { maxByteLength: 4 });
const fixed = new Uint16Array(b, 2, 1), tracking = new Uint16Array(b, 2);
function fail() {
  throw 17;
}
fail.valueOf = fail;
function rejected(receiver) {
  for (
    const method of [fixed.every, fixed.map, fixed.at, fixed.with, fixed.keys]
  ) {
    try {
      method.call(receiver, fail);
      return false;
    } catch (e) {
      if (!(e instanceof TypeError)) return false;
    }
  }
  return true;
}
Object.defineProperty(fixed, "constructor", { get: fail });
const unbranded = rejected(new Proxy(fixed, { get: fail }));
b.resize(2);
const shrunk = rejected(fixed) && tracking.every(fail)
  && tracking.map(fail).length === 0 && tracking.indexOf(0, fail) === -1
  && tracking.keys().next().done;
b.resize(4);
const recovered = fixed.at({
  valueOf() {
    return 0;
  },
}) === 0;
b.transfer();
unbranded && shrunk && recovered && rejected(fixed) && rejected(tracking);
