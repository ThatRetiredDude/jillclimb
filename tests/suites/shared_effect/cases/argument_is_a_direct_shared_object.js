let block = new SharedArrayBuffer(8);
let trapped = false,
  proxy = new Proxy(block, {
    get() {
      trapped = true;
    },
  });
let reject = x => {
  try {
    inspect(null, x);
    return false;
  } catch (e) {
    return e instanceof TypeError;
  }
};
!inspect(null, block) && reject(null) && reject(3) && reject(proxy)
  && reject(Object.create(SharedArrayBuffer.prototype))
  && reject(new ArrayBuffer(8)) && reject(new Uint8Array(block)) && !trapped;
