let log = "",
  x = 1,
  inner = Object.create({
    get [Symbol.unscopables]() {
      log += this === inner ? "u" : "!";
      return Object.create({
        get x() {
          log += "b";
          return "yes";
        },
      });
    },
    get x() {
      throw 0;
    },
  });
let result;
with ({ x: 2 }) with (inner) result = x;
log === "ub" && result === 2 && x === 1;
