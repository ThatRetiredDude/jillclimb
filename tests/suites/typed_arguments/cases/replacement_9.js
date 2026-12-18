var a = new Uint8Array([1]), err;
try {
  a.with(999, {
    valueOf: function() {
      throw 17;
    },
  });
} catch (e) {
  err = e;
}
err === 17;
