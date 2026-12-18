// Stepping must reject every primitive, without closing the iterator
// or undoing earlier assignments.
for (const result of [null, undefined, true, 0, 1n, "x", Symbol()]) {
  let steps = 0, closes = 0;
  const source = {
    [Symbol.iterator]() {
      return this;
    },
    next() {
      return ++steps < 3 ? { value: steps } : result;
    },
    return() {
      ++closes;
      return {};
    },
  };
  let a, b, c = 4;
  throws(TypeError, () => [a, b, c] = source);
  check(a === 1 && b === 2 && c === 4 && closes === 0);
  steps = 0;
  let sum = 0;
  throws(TypeError, () => {
    for (const n of source) sum += n;
  });
  check(steps === 3 && sum === 3 && closes === 0);
}

// A throwing step (including its done getter) propagates without closing.
throws(TypeError, () => {
  const [a] = { [Symbol.iterator]: 1 };
});
const marker = {};
function fail() {
  throw marker;
}
for (const next of [fail, () => ({
  get done() {
    fail();
  },
}), () => ({
  get value() {
    fail();
  },
})]) {
  let closed = false, caught;
  const source = {
    [Symbol.iterator]() {
      return this;
    },
    next,
    return() {
      closed = true;
    },
  };
  try {
    const [x] = source;
  } catch (e) {
    caught = e;
  }
  check(caught === marker && !closed);
}

// An invalid return result overrides break and return, but not a throw.
let closes = 0;
const early = {
  [Symbol.iterator]() {
    return this;
  },
  next: () => ({ value: 1 }),
  return() {
    ++closes;
    return null;
  },
};
throws(TypeError, () => {
  for (const n of early) break;
});
throws(TypeError, () => {
  for (const n of early) return n;
});
let caught;
try {
  for (const n of early) throw marker;
} catch (e) {
  caught = e;
}
check(caught === marker && closes === 3);

// An executing generator cannot reenter, but may handle that error and yield.
function* sequence() {
  throws(TypeError, () => active.next());
  throws(TypeError, () => active.return());
  yield 9;
}
const active = sequence();
check(active.next().value === 9 && active.next().done);
const helper = [3].values().map(n => n + 1);
throws(TypeError, () => active.next.call(helper));
throws(TypeError, () => helper.next.call(active));
check(helper.next().value === 4);

const strings = String.prototype[Symbol.iterator];
for (const value of [null, undefined])
  throws(TypeError, () => strings.call(value));
check(strings.call(53).next().value === "5");
true;
