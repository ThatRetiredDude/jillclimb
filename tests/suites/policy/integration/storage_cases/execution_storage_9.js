try {
  /(a+|bb)c+/.test("abbc");
} catch (e) {
  false;
}
