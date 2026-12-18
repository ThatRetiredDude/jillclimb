function sum(o) {
  let n = 0;
  for (const k in o) n += o[k];
  return n;
}
let n = 0, a = { one: 1, two: 2 };
outer: for (let i in a) {
  for (let j in a) {
    n += sum(a) * a[i] + a[j];
    continue outer;
  }
  n += 100;
}
n;
