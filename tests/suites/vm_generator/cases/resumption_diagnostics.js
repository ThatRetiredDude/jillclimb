const original = TypeError.prototype;
TypeError = () => {
  throw 1;
};
const sent = {
  [Symbol.toPrimitive]() {
    throw 2;
  },
};
const brand = "generator method cannot resume an iterator helper";
let last;
function rejected(receiver, message) {
  for (const method of [g.next, g.return, g.throw]) {
    try {
      method.call(receiver, sent);
      return false;
    } catch (e) {
      if (e === last || Object.getPrototypeOf(e) !== original) return false;
      const d = Object.getOwnPropertyDescriptor(e, "message");
      if (
        !d || d.value !== message || d.enumerable
        || !d.configurable || !d.writable
      ) return false;
      last = e;
    }
  }
  return true;
}
const g = (function*() {
  yield rejected(g, "cannot resume a running generator");
  return sent;
})();
const helper = [7].values().map(x => rejected(helper, brand) ? x : 0);
const joint = Iterator.concat([8]);
Object.defineProperty(helper, Symbol.toStringTag, {
  get() {
    throw 3;
  },
});
g.next().value && g.next().value === sent && g.next().done
  && rejected(helper, brand) && helper.next().value === 7
  && helper.next().done && rejected(helper, brand)
  && rejected(joint, brand) && joint.next().value === 8;
