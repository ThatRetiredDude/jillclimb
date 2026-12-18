while (count < 4096) {
  let t = { a: count++ };
  t.self = t;
}
count;
