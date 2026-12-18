let a, b, x = 3, i = 0, it = {};
it[Symbol.iterator] = () => it;
it.next = () => ({ done: i === 2, value: ++i });
for (let x of it) {
  if (x === 1) a = () => x;
  else b = () => x;
  x *= 10;
}
x + a() + b();
