let log = "";
function* g(n = 2) {
  try {
    n += yield () => n;
    return n;
  } catch (e) {
    log += e;
  } finally {
    yield n;
    log += "f";
  }
}
let a = g(), b = g(7), alias = b, c = g();
let read = b.next().value;
c.return(0).done && read() === 7;
