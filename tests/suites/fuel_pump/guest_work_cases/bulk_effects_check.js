// The first write proved the path empty. This getter changes it.
Object.assign(receiver, {
  a: 1,
  get b() {
    Object.defineProperty(ancestor, "c", {
      set(value) {
        if (this === receiver && value === 3) ++writes;
      },
    });
    return 2;
  },
  c: 3,
});
const result = Object.defineProperties(
  {},
  {
    a: descriptor,
    b: descriptor,
    get c() {
      descriptor.value = 42;
      return descriptor;
    },
    d: descriptor,
  },
);
// A missing return method from a getter cannot suppress the next lookup.
Object.defineProperty(zipInput, "return", {
  configurable: true,
  get() {
    Object.defineProperty(this, "return", {
      value() {
        ++closes;
        return {};
      },
    });
    return null;
  },
});
zip.return().done && closes === 1 && writes === 1
  && !Object.hasOwn(receiver, "c")
  && result.a === 17 && result.b === 17 && result.c === 42 && result.d === 42;
