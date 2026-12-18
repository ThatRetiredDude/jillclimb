let x = 1, y = 7;
function* g() {
  x = yield y;
}
let a = g();
a.next();
a;
