// Iterator can be subclassed, but not used to construct an unbranded base.
throws(TypeError, () => Iterator());
throws(TypeError, () => new Iterator());
class Cursor extends Iterator {}
const cursor = new Cursor();
for (const key of ["constructor", Symbol.toStringTag]) {
  const { set } = Object.getOwnPropertyDescriptor(Iterator.prototype, key);
  throws(TypeError, () => set.call(undefined, 1));
  throws(TypeError, () => set.call(Iterator.prototype, 1));
  set.call(cursor, 1);
  check(Object.hasOwn(cursor, key) && cursor[key] === 1);
}

// Validate the argument before reading next. Close once, even if close fails.
function invalid(method, type, ...args) {
  let closes = 0;
  const source = {
    get next() {
      throw 1;
    },
    return() {
      ++closes;
      throw 2;
    },
  };
  throws(type, () => Iterator.prototype[method].call(source, ...args));
  check(closes === 1);
}
for (const key of [
  "every",
  "some",
  "filter",
  "find",
  "map",
  "flatMap",
  "forEach",
  "reduce",
]) {
  invalid(key, TypeError, {});
}
for (const method of ["drop", "take"]) {
  for (const n of [NaN, -1, -Infinity, 2 ** 53]) invalid(method, RangeError, n);
  for (const n of [1n, Symbol(), Object.create(null)])
    invalid(method, TypeError, n);
}
const noConversion = {
  valueOf() {
    throw 3;
  },
  toString() {
    throw 4;
  },
};
for (const method of ["chunks", "windows"]) {
  for (const n of [0, -1, 2 ** 32]) invalid(method, RangeError, n);
  for (
    const n of [noConversion, null, true, "2", 2n, Symbol(), 0.5, NaN, Infinity]
  ) {
    invalid(method, TypeError, n);
  }
}
invalid("windows", TypeError, 2, noConversion);
invalid("windows", TypeError, 2, "bad");
check([4].values().windows(2, "only-full").next().done);
check([4].values().windows(2, "allow-partial").next().value[0] === 4);
invalid("join", TypeError, Object.create(null));
invalid("join", TypeError, Symbol());
throws(TypeError, () => [].values().reduce(() => 1));
check([].values().reduce(() => 1, undefined) === undefined);
throws(TypeError, () => [3].values().flatMap(n => n).next());

// Reject bad iterator methods during acquisition, malformed results on step.
const badMethod = { [Symbol.iterator]: false };
const badIterator = { [Symbol.iterator]: () => 0 };
for (const input of [false, badMethod, badIterator]) {
  throws(TypeError, () => Iterator.from(input));
}
throws(TypeError, () => Iterator.concat([], 1));
throws(TypeError, () => Iterator.concat(badMethod));
let steps = 0;
const broken = Iterator.concat([1], {
  [Symbol.iterator]() {
    return {
      next() {
        ++steps;
        return null;
      },
    };
  },
});
check(broken.next().value === 1 && steps === 0);
throws(TypeError, () => broken.next());
check(broken.next().done && steps === 1);

// Strict zip detects a short input in either position, skips its value
// accessor, closes the remaining iterator, and stays done after failure.
for (const zip of [Iterator.zip, Iterator.zipKeyed]) {
  throws(TypeError, () => zip(null));
  throws(TypeError, () => zip([], 1));
  throws(TypeError, () => zip([], { mode: "other" }));
  throws(TypeError, () => zip([], { mode: "longest", padding: 0 }));
  for (const input of [badMethod, badIterator])
    throws(TypeError, () => zip([input]));
  for (const shorterFirst of [true, false]) {
    let closed = 0;
    const done = {
      next: () => ({
        done: true,
        get value() {
          throw 5;
        },
      }),
    };
    const more = {
      next: () => ({
        get value() {
          if (shorterFirst) throw 6;
          return 7;
        },
      }),
      return() {
        ++closed;
        return {};
      },
    };
    const inputs = shorterFirst ? [done, more] : [more, done];
    const helper = zip(inputs, { mode: "strict" });
    throws(TypeError, () => helper.next());
    check(closed === 1 && helper.next().done);
    const uneven = zip(shorterFirst ? [[1], [2, 3]] : [[1, 3], [2]], {
      mode: "strict",
    });
    check(uneven.next().value[0] === 1);
    throws(TypeError, () => uneven.next());
  }
  const rows = zip([[1], [2]], { mode: "strict" });
  check(rows.next().value[1] === 2 && rows.next().done);
}
true;
