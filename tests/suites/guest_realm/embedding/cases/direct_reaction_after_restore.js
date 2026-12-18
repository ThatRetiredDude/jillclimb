let entered = false;
function child() {
  entered = true;
}
Promise.resolve().then(() => {
  try {
    child();
    return 1;
  } catch (e) {
    if (e instanceof RangeError) return 0;
    throw e;
  }
});
