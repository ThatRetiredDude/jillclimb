let trace = "";
const p = new Proxy(
  {},
  {
    get(t, k, r) {
      if (r !== p) throw 1;
      if (k === "source") {
        trace += "S";
        return {
          toString() {
            trace += "s";
            return "a/b";
          },
        };
      }
      if (k === "flags") {
        trace += "F";
        return {
          toString() {
            trace += "f";
            return "gi";
          },
        };
      }
      throw 2;
    },
  },
);
RegExp.prototype.toString.call(p) === "/a/b/gi" && trace === "SsFf";
