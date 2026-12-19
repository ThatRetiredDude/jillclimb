let x = 1, y = 7;
function* g() {
  x = yield y;
}
let b = g(), a = g();
b.next();
a.next();
a;
