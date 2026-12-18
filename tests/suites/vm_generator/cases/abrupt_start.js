var calls = 0;
function* f() {
  ++calls;
  yield;
}
var g = f(), a = g.return(3), b = g.return(4), h = f(), reason = {}, caught = 0;
try {
  h.throw(reason);
} catch (e) {
  if (e === reason) ++caught;
}
try {
  h.throw(reason);
} catch (e) {
  if (e === reason) ++caught;
}
caught === 2 && calls === 0 && a.done && b.done && a.value === 3
  && b.value === 4
  && g.next().done && h.next().done;
