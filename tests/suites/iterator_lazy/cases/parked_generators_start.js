let trace = "", current;
function* outer() {
  try {
    yield 3;
    yield 5;
  } finally {
    trace += "O";
  }
}
function* inner(value) {
  try {
    yield value;
    yield value + 1;
  } finally {
    trace += value;
  }
}
const source = outer();
const helper = source.flatMap(x => current = inner(x));
const first = helper.next(), saved = current, alias = helper;
source.next = current.next = function() {
  throw 12;
};
!first.done && first.value === 3 && trace === "";
