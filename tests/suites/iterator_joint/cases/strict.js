let log = "";
function input(n) {
  return {
    next() {
      log += n;
      return {
        done: n < 3,
        get value() {
          throw 7;
        },
      };
    },
    return() {
      log += "r" + n;
      throw 4;
    },
  };
}
const h = Iterator.zip([input(1), input(2), input(3), input(4)], {
  mode: "strict",
});
let typed = false;
try {
  h.next();
} catch (e) {
  typed = e instanceof TypeError;
}
const equal = Iterator.zip([[3], [4]], { mode: "strict" });
const row = equal.next().value;
typed && log === "123r4r3" && row.length === 2 && row[0] === 3 && row[1] === 4
  && equal.next().done && h.next().done;
