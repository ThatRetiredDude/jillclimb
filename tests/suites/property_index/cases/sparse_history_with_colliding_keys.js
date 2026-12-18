const o = { a: 11, b: 12, c: 13, d: 14 };
function wrap(parent) {
  for (var i = 0; i < 32768; i++) parent = { x: parent };
  return parent;
}
const nested = wrap(o), s = Symbol();
s;
