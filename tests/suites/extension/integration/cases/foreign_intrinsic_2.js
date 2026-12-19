let saved = Proxy;
delete globalThis.Proxy;
let exposed = false;
try {
  exposed = probe() === saved;
} catch (_) {}
exposed;
