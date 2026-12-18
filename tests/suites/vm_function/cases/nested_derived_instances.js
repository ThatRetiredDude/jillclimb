class A {
  constructor(n) {
    this.n = n;
  }
}
class B extends A {
  next = this.n > 0 ? new B(this.n - 1) : null;
}
let i = 127;
try {
  let item = new B(i);
  while (item !== null) {
    if (item.n !== i) throw i;
    i--;
    item = item.next;
  }
} catch (e) {
  i = 0;
}
i === -1;
