// Two equal-length wrappers still share one allocation. A second wrapper
// alone must not imply that the underlying allocation grew.
const left = new Int32Array(new SharedArrayBuffer(4));
alias(left.buffer);
left[0] = 40;
const right = new Int32Array(new SharedArrayBuffer(4));
alias(right.buffer, left.buffer);

// A deadline and a ready job capture different realms. The grant to invoke
// the host's legacy callable is not part of its guest identity.
const a = child(), b = child(), saved = legacy;
const timer = a.Atomics.waitAsync(right, 0, 40, 2.1);
let result, rejected;
timer.value.then(v => { result = v; });
const callback = Proxy.revocable(b.Object, {});
Promise.resolve().then(callback.proxy).catch(e => { rejected = e; });
callback.revoke();
const peer = new Uint8Array(new SharedArrayBuffer(8));
peer.buffer;
