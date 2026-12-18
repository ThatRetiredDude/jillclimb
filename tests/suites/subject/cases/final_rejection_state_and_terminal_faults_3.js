assert(true);
Promise.reject(0);
try {
  assert(false);
} catch (_) {}
