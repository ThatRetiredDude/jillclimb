let p = new Proxy([5], {
    has() {
      throw 4;
    },
  }),
  a = Array.prototype;
try {
  a.indexOf.call(p, 5, Symbol());
  false;
} catch (e) {
  e instanceof TypeError && a.at.call(p, -1.5) === 5;
}
