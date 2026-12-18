function C(x, ...xs) {
  if (new.target !== C) throw 1;
  this.get = () => this.n;
  this.n = x + xs[0] + xs.length;
  return 44;
}
const c = new C(3, 4);
c.get();
