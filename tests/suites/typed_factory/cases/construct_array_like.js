let log = "",
  src = {
    get length() {
      log += "l";
      return {
        valueOf() {
          log += "v";
          return 3;
        },
      };
    },
    get 0() {
      log += "a";
      return {
        valueOf() {
          src[1] = 7;
          return 1;
        },
      };
    },
  };
let a = new Float32Array(src);
log === "lva" && a[0] === 1 && a[1] === 7 && Number.isNaN(a[2]);
