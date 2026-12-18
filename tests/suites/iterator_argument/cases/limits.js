let log = "", count = 0;
const token = {};
const source = {
  get next() {
    log += "n";
    throw 1;
  },
  get return() {
    log += "r";
    throw 2;
  },
};
const cases = [
  [NaN, RangeError, "limit must not be NaN"],
  [-Infinity, RangeError, "limit must not be negative"],
  [2 ** 53, RangeError, "finite limit must be less than 2^53"],
  [Symbol("private"), TypeError, "iterator limit cannot be a symbol"],
  [1n, TypeError, "iterator limit cannot be a BigInt"],
];
for (const key of ["take", "drop"]) {
  for (const [x, kind, message] of cases) {
    log = "";
    const arg = {
      [Symbol.toPrimitive](hint) {
        log += hint;
        return x;
      },
    };
    try {
      Iterator.prototype[key].call(source, arg);
    } catch (error) {
      if (
        log !== "numberr" || !(error instanceof kind)
        || error.message !== message
      )
        throw 3;
      ++count;
    }
  }
  log = "";
  try {
    Iterator.prototype[key].call(source, {
      valueOf() {
        log += "v";
        throw token;
      },
    });
  } catch (error) {
    if (error !== token || log !== "vr") throw 4;
    ++count;
  }
  log = "";
  try {
    Iterator.prototype[key].call(source, {
      [Symbol.toPrimitive]() {
        return {};
      },
    });
  } catch (error) {
    if (!(error instanceof TypeError) || log !== "r") throw 5;
    ++count;
  }
}
count === 14
  && [1].values().take(-0.5).next().done
  && [1].values().drop(-0.5).next().value === 1
  && [1].values().take(Infinity).next().value === 1
  && [1].values().drop(Infinity).next().done
  && [1, 2].values().drop("1.8").next().value === 2
  && [1].values().take(Number.MAX_SAFE_INTEGER).next().value === 1;
