let x = 1, n = 0;
outer: for (let i = 0; i < 4; i++)
  with ({ x: 2 }) {
    n += x;
    if (i === 1) break outer;
    continue outer;
  }
let obj = { x: 3 };
try {
  with (obj) throw x;
} catch (e) {
  n += e + x;
}
x === 1 && n === 8;
