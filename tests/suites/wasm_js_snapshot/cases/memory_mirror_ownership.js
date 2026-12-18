function verifyMemory() {
  const proto = WebAssembly.Memory.prototype;
  const get = Object.getOwnPropertyDescriptor(proto, "buffer").get;
  // Collection may reuse a discarded buffer slot. A new buffer has no grant.
  const fresh = new ArrayBuffer(primary.byteLength);
  for (const target of [fresh, fake, primary, new Proxy(first, {})]) {
    for (const method of [get, proto.grow]) {
      try {
        method.call(target, 0);
        return false;
      } catch (error) {
        if (!(error instanceof TypeError)) return false;
      }
    }
  }
  if (get.call(first) !== primary || new Uint8Array(primary)[0] !== 42)
    return false;
  first.grow(0);
  const next = first.buffer;
  if (
    primary.byteLength !== 0 || next === primary
    || new Uint8Array(next)[1] !== 11
  ) return false;
  new Uint8Array(next).set([12, 13]);
  write();
  return new Uint8Array(next)[0] === 42 && new Uint8Array(next)[1] === 13
    && new Uint8Array(fresh)[0] === 0
    && second.buffer === other && new Uint8Array(other)[0] === 23;
}
verifyMemory();
