let log = "";
function make(stepError) {
  let i = 0;
  return {
    [Symbol.iterator]() {
      return this;
    },
    next() {
      if (++i === 3) {
        if (stepError) throw 11;
        return {
          value: {
            get next() {
              throw 12;
            },
          },
        };
      }
      const n = i;
      return {
        value: {
          return() {
            log += n;
            throw 13;
          },
        },
      };
    },
    return() {
      log += "o";
      throw 14;
    },
  };
}
let a, b;
try {
  Iterator.zip(make(false));
} catch (e) {
  a = e;
}
try {
  Iterator.zip(make(true));
} catch (e) {
  b = e;
}
a === 12 && b === 11 && log === "21o21";
