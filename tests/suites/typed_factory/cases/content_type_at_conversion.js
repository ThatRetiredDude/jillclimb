function typeError(f) {
  try {
    f();
    return false;
  } catch (e) {
    return e instanceof TypeError;
  }
}
let empty = new BigInt64Array(0), source = BigInt64Array.of(-2n);
typeError(() => new Uint8Array(empty))
  && Uint8Array.from(empty).length === 0
  && BigInt64Array.from(new Uint8Array(0)).length === 0
  && typeError(() => Uint8Array.from(source))
  && Uint8Array.from(source, Number)[0] === 254
  && BigInt64Array.from(Uint8Array.of(254), BigInt)[0] === 254n;
