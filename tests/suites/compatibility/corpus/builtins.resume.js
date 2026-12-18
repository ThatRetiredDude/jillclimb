// Exercise the same references through object, collection and numeric built-ins.
(function() {
  if (
    !JSON.isRawJSON(raw)
    || JSON.stringify(row, (k, v) => k === "id" ? raw : v) !== source
    || JSON.parse(JSON.stringify(row.values, null, 2)).join()
      !== row.values.join()
  )
    return "JSON precision";
  if (
    !Object.isFrozen(raw) || errors.errors[0] !== row || errors.cause !== proxy
    || Object.getPrototypeOf(proxy) !== null
    || Object.assign({}, proxy)[id] !== row.id
  )
    return "object identity";
  const descriptors = Object.getOwnPropertyDescriptors(proxy);
  const copy = Object.defineProperties({}, descriptors);
  if (
    Reflect.get(proxy, "total", new Builder(20, 22)) !== 42 || copy.total !== 14
    || maximum(...Object.values(proxy)[0]) !== 5 || !Reflect.has(proxy, id)
    || !Reflect.set(proxy, "new", 42) || columns.new !== 42
    || !Reflect.deleteProperty(proxy, "new")
    || !Reflect.preventExtensions(proxy)
    || Reflect.isExtensible(columns)
  ) return "proxy forwarding";
  revoke();
  try {
    Reflect.ownKeys(proxy);
    return "revocation";
  } catch (e) {
    if (!(e instanceof TypeError)) return "proxy error";
  }
  if (
    groups.get(1).join() !== "3,1,1,5" || groups.get(0)[0] !== 4
    || !unique.intersection(primes).isSubsetOf(primes)
    || !primes.difference(unique).isDisjointFrom(unique)
    || !unique.union(primes).isSupersetOf(primes)
    || [...unique.symmetricDifference(primes)].join() !== "1,4,2"
  ) return "sets";
  if (pairs.map(chunk => chunk.join()).join("/") !== "0,9,0/13,0")
    return "lazy cursors";
  const sorted = sparse.toSorted((a, b) => a - b);
  if (
    sorted.join() !== "1,2,3,," || !(4 in sorted)
    || sparse.splice(1, 2, 9, 8).join() !== ",1" || 3 in sparse
    || sparse.toSpliced(3, 1).toReversed().join() !== "2,8,9,3"
  ) return "array holes";
  if (sparse.reverse().copyWithin(3, 0, 2).join() !== "2,,8,2," || 4 in sparse)
    return "copying holes";
  const nested = Array.from(
    groups.values(),
    part => part.slice().sort((a, b) => b - a),
  );
  if (
    nested.flat().join() !== "5,3,1,1,4"
    || nested.flatMap(x => x.concat(0)).join() !== "5,3,1,1,0,4,0"
  ) return "array order";
  const head = bytes.subarray(0, 3);
  if (
    bytes.toBase64({ alphabet: "base64url", omitPadding: true }) !== "AAEC_v8"
    || head.setFromBase64("QUI=").written !== 2 || bytes[1] !== 66
    || bytes.slice().reverse().map(x => x & 15).join() !== "15,14,2,2,1"
  ) return "base64";
  if (
    !Object.is(half[1], -0) || half.toSorted().join() !== "-1.25,0,1.5,3.25"
    || half.filter(x => x > 0).reduce((a, b) => a + b) !== 4.75
    || Math.sumPrecise([1e100, ...half, -1e100]) !== 3.5
  ) return "floating point";
  const square = row.id ** 2n;
  if (
    Number.isSafeInteger(Number(row.id))
    || Number(row.id).toFixed() !== "9007199254740992"
    || BigInt.asUintN(64, square) !== (1n << 54n) + 1n
    || BigInt.asIntN(32, ~row.id) !== -2n || square / row.id !== row.id
    || square % row.id !== 0n
    || square.toString(16) !== "400000000000040000000000001"
  )
    return "integer arithmetic";
  return true;
})();
