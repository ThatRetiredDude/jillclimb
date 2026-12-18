const from = Temporal.Instant.fromEpochMilliseconds;
const convert = Date.prototype.toTemporalInstant;
const limit = 8640000000000000, ns = 8640000000000000000000n;
function rejects(kind, action) {
  try {
    action();
  } catch (e) {
    return e instanceof kind;
  }
  return false;
}
const trap = {
  get [Symbol.toPrimitive]() {
    throw 42;
  },
};
from(-limit).epochNanoseconds === -ns && from(limit).epochNanoseconds === ns
  && convert.call(new Date(-limit)).epochNanoseconds === -ns
  && convert.call(new Date(limit)).epochNanoseconds === ns
  && rejects(RangeError, () => from(limit + 1))
  && rejects(RangeError, () => from(-limit - 1))
  && rejects(RangeError, () => convert.call(new Date(NaN)))
  && rejects(TypeError, () => convert.call(0))
  && rejects(TypeError, () => convert.call(trap))
  && rejects(RangeError, () => new Temporal.ZonedDateTime(ns + 1n, trap))
  && rejects(TypeError, () => new Temporal.ZonedDateTime(ns, trap));
