const cause = {};
let trace = "";
const left = {
  next() {
    return { value: undefined };
  },
  return() {
    trace += "L";
    throw 1;
  },
};
const middle = {
  next() {
    return {
      get value() {
        trace += "M";
        throw cause;
      },
    };
  },
  return() {
    trace += "!";
  },
};
const right = {
  next() {
    trace += "!";
  },
  get return() {
    trace += "R";
    pause(42);
    return function() {
      trace += this === right ? "r" : "!";
      return 0;
    };
  },
};
const it = Iterator.zip([left, middle, right], { mode: "strict" });
let caught;
try {
  it.next();
} catch (e) {
  caught = e;
}
caught === cause && it.next().done && it.return().done;
