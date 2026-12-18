let calls = "", remaining = 2;
const empty = {
  next() {
    calls += "e";
    return {
      done: true,
      get value() {
        throw 1;
      },
    };
  },
  return() {
    throw 2;
  },
};
const more = {
  next() {
    calls += "m";
    return { done: remaining-- === 0 };
  },
  return() {
    throw 3;
  },
};
const tail = {
  [Symbol.iterator]() {
    calls += "t";
    return [7].values();
  },
};
const key = Symbol(), mode = { mode: "longest" };
const zipped = Iterator.zipKeyed({ empty, [key]: more }, mode);
const sequence = Iterator.concat(zipped, tail);
function valid(row) {
  return !row.done && Object.getPrototypeOf(row.value) === null
    && Object.hasOwn(row.value, "empty") && row.value.empty === undefined
    && Object.hasOwn(row.value, key) && row.value[key] === undefined;
}
const first = sequence.next();
calls === "em" && valid(first);
