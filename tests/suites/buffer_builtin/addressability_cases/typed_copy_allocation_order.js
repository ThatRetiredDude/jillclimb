function rejected(n, kind) {
  try {
    new BigInt64Array(new Uint8Array(n));
  } catch (e) {
    return e instanceof kind;
  }
  return false;
}
rejected(32, RangeError) && rejected(31, TypeError) && rejected(0, TypeError)
  && BigInt64Array.from(new Uint8Array(0)).length === 0;
