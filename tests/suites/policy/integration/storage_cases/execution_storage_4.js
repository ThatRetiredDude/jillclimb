try {
  const view = new BigInt64Array(1);
  const wide = Atomics.store(view, 0, "0x1ffffffffffffffff");
  wide === 36893488147419103231n
    && Atomics.load(view, 0) === -1n
    && BigInt.asIntN(65, "0x10000000000000001") === -18446744073709551615n
    && wide > "36893488147419103230"
    && !(wide >= "1e2")
    && parseInt(-10121n, 2) === -5;
} catch (e) {
  false;
}
