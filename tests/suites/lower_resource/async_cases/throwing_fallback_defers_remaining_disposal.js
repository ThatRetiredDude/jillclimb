const body = {}, fallback = {}, first = {};
function stored(object, key, value) {
  const d = Object.getOwnPropertyDescriptor(object, key);
  return d.value === value && d.writable && !d.enumerable && d.configurable;
}
try {
  using a = {
    [Symbol.dispose]() {
      events += "A";
      throw first;
    },
  };
  await using b = {
    [Symbol.dispose]() {
      events += "B";
      throw fallback;
    },
  };
  throw body;
} catch (outer) {
  events += "C";
  const inner = outer.suppressed;
  return outer instanceof SuppressedError && inner instanceof SuppressedError
    && stored(outer, "error", first) && stored(outer, "suppressed", inner)
    && stored(inner, "error", fallback) && stored(inner, "suppressed", body);
}
