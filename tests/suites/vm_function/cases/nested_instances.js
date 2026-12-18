let n = 0;
class C {
  x = ++n;
  next = n < 128 ? new C() : null;
}
let c = new C(), i = 1;
while (c !== null) {
  if (c.x !== i) throw i;
  i++;
  c = c.next;
}
n === 128 && i === 129;
