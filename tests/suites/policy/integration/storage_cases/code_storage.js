function test(v) {
  while (v > 1) {
    let next = v - 1;
    v = next;
  }
  return /a+/.test("a") && v === 1;
}
test(3);
