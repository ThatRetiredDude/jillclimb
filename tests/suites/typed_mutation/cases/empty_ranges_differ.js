function invalidated(fill, end) {
  let b = new ArrayBuffer(2), a = new Uint8Array(b);
  let last = {
    valueOf() {
      b.transfer();
      return end;
    },
  };
  try {
    if (fill) a.fill(0, 0, last);
    else a.copyWithin(0, 0, last);
  } catch (e) {
    return e instanceof TypeError;
  }
  return false;
}
invalidated(true, 0) && !invalidated(false, 0) && invalidated(false, 1);
