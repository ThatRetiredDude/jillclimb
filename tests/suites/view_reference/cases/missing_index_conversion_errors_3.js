var a = new Uint8Array(0);
a["-0"] = {
  valueOf: function() {
    return 2n;
  },
};
