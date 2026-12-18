// Copying properties or supplying service selectors cannot forge a grant.
function check(W) {
  const method = W.Module.exports;
  method.context = { id: 0, kind: 5 };
  for (const input of [method.context, 99, 151, W.Module.prototype]) {
    try {
      method.call(method.context, input, method.context);
      return false;
    } catch (e) {
      if (!(e instanceof TypeError)) return false;
    }
  }
  const valid = new Uint8Array([0, 97, 115, 109, 1, 0, 0, 0]);
  return method(new W.Module(valid)).length === 0;
}
!("__willclimb" in globalThis) && "WebAssembly" in globalThis
  && check(WebAssembly);
