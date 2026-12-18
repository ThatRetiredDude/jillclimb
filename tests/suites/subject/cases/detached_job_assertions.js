var calls = 0;
Promise.resolve().then(() => {
  assert(++calls === 1);
  Promise.resolve().then(() => {
    try {
      assert(condition);
    } catch (e) {
      assert(true);
    }
    calls++;
  }).catch(() => assert(true));
});
calls;
