let log = "";
function iter(name) {
  let i = 0;
  return {
    [Symbol.iterator]() {
      return this;
    },
    next() {
      return { value: ++i, done: i > 2 };
    },
    return() {
      log += name;
      return {};
    },
  };
}
function f() {
  outer: for (let x of iter("o")) {
    for (let y of iter("i")) {
      try {
        return x + y;
      } finally {
        log += "f";
        if (x === 1) continue outer;
      }
    }
  }
}
f() === 3 && log === "fifio";
