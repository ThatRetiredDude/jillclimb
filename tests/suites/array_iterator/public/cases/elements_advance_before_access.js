let first = true, mark = {}, caught = false, nested;
let size = {
  valueOf: function() {
    if (first) {
      first = false;
      throw mark;
    }
    return 3;
  },
};
let source = { length: size, 1: 7, 2: 9 };
Object.defineProperty(source, "0", {
  get: function() {
    nested = it.next().value;
    throw this;
  },
});
let it = Array.prototype.entries.call(source);
try {
  it.next();
} catch (e) {
  caught = e === mark;
}
let second = false;
try {
  it.next();
} catch (e) {
  second = e === source;
}
let final = it.next().value;
caught && second && nested[0] === 1 && nested[1] === 7
  && final[0] === 2 && final[1] === 9 && it.next().done;
