// Writes through different wrappers must leave the unseen suffix intact.
const prefix = after.join() === "11,22,33";
before[0]++;
middle[1]++;
prefix && before.length === 1 && middle.length === 2
  && after.join() === "12,23,33"
  && live.length === 12 && fixed.length === 8 && fixed[0] === 42
  && live[11] === 42
  && boxed instanceof other.Number && +boxed === 17
  && waiting.value instanceof other.Promise
  && woken === "" && Atomics.notify(before, 0) === 1;
