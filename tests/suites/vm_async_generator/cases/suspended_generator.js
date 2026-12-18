var n = 0;
async function* g() {
  n = 1;
  let sent = yield 2;
  return sent * 2;
}
var it = g();
n === 0 && Object.getPrototypeOf(it) === g.prototype
  && it[Symbol.asyncIterator]() === it;
