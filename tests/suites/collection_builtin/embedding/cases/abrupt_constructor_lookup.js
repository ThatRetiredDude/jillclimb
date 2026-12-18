let marker = {}, opened = 0;
let items = {
  get [Symbol.iterator]() {
    opened++;
    throw "iterator";
  },
};
let target = new Proxy(function() {}, {
  get(t, k) {
    if (k !== "prototype") throw k;
    throw marker;
  },
});
function prototypeThrows(C, arg) {
  try {
    Reflect.construct(C, [arg], target);
  } catch (e) {
    return e === marker;
  }
  return false;
}
function check(C, name) {
  function Derived() {}
  let reads = 0;
  Object.defineProperty(Derived.prototype, name, {
    get() {
      reads++;
      if (reads === 1) throw marker;
      return reads === 2 ? 0 : {};
    },
  });
  Reflect.construct(C, [null], Derived);
  for (let i = 1; i <= 3; i++) {
    try {
      Reflect.construct(C, [items], Derived);
      return false;
    } catch (e) {
      if (reads !== i || (i === 1 ? e !== marker : !(e instanceof TypeError)))
        return false;
    }
  }
  return prototypeThrows(C, items);
}
check(Map, "set") && check(WeakMap, "set") && check(Set, "add")
  && check(WeakSet, "add")
  && prototypeThrows(WeakRef, {})
  && prototypeThrows(FinalizationRegistry, () => {})
  && opened === 0;
