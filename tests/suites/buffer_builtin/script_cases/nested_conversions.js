var n = 64,
  arg = {
    valueOf: function() {
      if (n) {
        n--;
        return new ArrayBuffer(arg).byteLength;
      }
      return 3;
    },
  };
new ArrayBuffer(arg).byteLength === 3 && n === 0;
