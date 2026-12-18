var a = new Uint8Array(1), log = "";
var key = {
  toString: function() {
    log += "K";
    a.buffer.transfer();
    return "0";
  },
};
var d = {
  get value() {
    log += "D";
    return {
      valueOf: function() {
        log += "V";
        return 1;
      },
    };
  },
};
!Reflect.defineProperty(a, key, d) && log === "KD";
