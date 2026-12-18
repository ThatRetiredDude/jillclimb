let seen = 0, marker = {};
const ctor = new Proxy(function() {}, {
  get(t, k) {
    if (k !== "prototype") throw "unexpected";
    seen++;
    throw marker;
  },
});
function rejected(C, arg) {
  try {
    Reflect.construct(C, [arg], ctor);
  } catch (e) {
    return e instanceof TypeError;
  }
  return false;
}
function intercepted(C, arg) {
  try {
    Reflect.construct(C, [arg], ctor);
  } catch (e) {
    return e === marker;
  }
  return false;
}
rejected(FinalizationRegistry, undefined) && rejected(FinalizationRegistry, {})
  && rejected(WeakRef, 100n) && seen === 0
  && intercepted(FinalizationRegistry, () => {}) && seen === 1
  && intercepted(WeakRef, {}) && seen === 2;
