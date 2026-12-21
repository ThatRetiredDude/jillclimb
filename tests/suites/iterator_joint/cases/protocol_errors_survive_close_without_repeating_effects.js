const marker = new TypeError("original");
let log = "";
function input(k) {
  return {
    next() {
      throw 1;
    },
    return() {
      log += k;
      throw 2;
    },
  };
}
function* sources(bad) {
  try {
    yield input("a");
    yield input("b");
    yield bad;
  } finally {
    log += "o";
  }
}
function collect(bad) {
  log = "";
  try {
    Iterator.zip(sources(bad));
  } catch (e) {
    return e;
  }
  throw 3;
}
const obj = {
  get [Symbol.iterator]() {
    log += "g";
    return true;
  },
};
const first = collect(obj);
if (log !== "gbao" || first.message !== "iterator method must be a function")
  throw 4;
const second = collect({
  [Symbol.iterator]() {
    log += "m";
    return Symbol.iterator;
  },
});
if (
  log !== "mbao"
  || second.message !== "iterator requires an object"
) throw 5;
const third = collect({
  get [Symbol.iterator]() {
    log += "g";
    throw marker;
  },
});
if (log !== "gbao" || third !== marker) throw 6;
const h = Iterator.concat({
  [Symbol.iterator]() {
    return {
      next() {
        return 2;
      },
    };
  },
});
let last;
try {
  h.next();
} catch (e) {
  last = e;
}
first instanceof TypeError && second instanceof TypeError
  && last instanceof TypeError
  && last.message === "iterator.next(): expected an object" && h.next().done;
