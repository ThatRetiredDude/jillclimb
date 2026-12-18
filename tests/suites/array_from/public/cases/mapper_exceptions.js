let n = 0,
  marker = {},
  iter = {
    next() {
      return { value: 1 };
    },
  };
Object.defineProperty(iter, Symbol.iterator, {
  get() {
    n++;
    return function() {
      return this;
    };
  },
});
let before = false;
try {
  Array.from(iter, null);
} catch (e) {
  before = n === 0 && e instanceof TypeError;
}
function map() {
  iter.return = function() {
    n++;
    throw 9;
  };
  throw marker;
}
try {
  Array.from(iter, map);
  false;
} catch (e) {
  before && n === 2 && e === marker;
}
