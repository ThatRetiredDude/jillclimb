const mark = {};
let overflow = false, failed = false;
const x = {
  length: 9007199254740991,
  get 0() {
    throw mark;
  },
};
x[Symbol.isConcatSpreadable] = true;
try {
  [1].concat(x);
} catch (e) {
  overflow = e instanceof TypeError;
}
x.length = 1;
try {
  [1].concat(x);
} catch (e) {
  failed = e === mark;
}
overflow && failed && [1].concat(2)[1] === 2;
