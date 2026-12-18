let reads = 0;
const list = {
  get length() {
    ++reads;
    throw new URIError();
  },
};
function rejected(call, target, kind, expected) {
  const before = reads;
  try {
    call(target);
  } catch (e) {
    return e instanceof kind && reads - before === expected;
  }
  return false;
}
const direct = f => Function.prototype.apply.call(f, null, list);
const reflect = f => Reflect.apply(f, null, list);
function callable() {
  throw new Error();
}
rejected(direct, 0, TypeError, 0)
  && rejected(reflect, 0, TypeError, 0)
  && rejected(direct, callable, URIError, 1)
  && rejected(reflect, callable, URIError, 1);
