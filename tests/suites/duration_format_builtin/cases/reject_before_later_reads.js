let reads = 0;
const bad = new Proxy(
  {},
  {
    get() {
      ++reads;
      throw 1;
    },
  },
);
function rejects(C, f) {
  try {
    f();
  } catch (e) {
    return e instanceof C;
  }
  return false;
}
rejects(TypeError, () => Intl.DurationFormat.prototype.format.call(null, bad))
  && rejects(
    TypeError,
    () => Temporal.Duration.prototype.toLocaleString.call({}, bad),
  )
  && rejects(RangeError, () => new Intl.DurationFormat("en", {
    localeMatcher: "invalid",
    get numberingSystem() {
      return bad.x;
    },
  }))
  && rejects(RangeError, () => new Intl.DurationFormat("en", {
    numberingSystem: "ab",
    get style() {
      return bad.x;
    },
  })) && reads === 0;
