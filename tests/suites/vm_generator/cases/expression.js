var x = 0;
function* f(a = x += 1) {
  return a + (yield 7);
}
var g = f(), y = x;
var first = g.next(999), second = g.next(41), last = g.next(4);
y === 1 && !first.done && first.value === 7
  && second.done && second.value === 42 && last.done
  && last.value === undefined;
