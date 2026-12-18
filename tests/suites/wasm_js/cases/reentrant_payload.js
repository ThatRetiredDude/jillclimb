const tag = new WebAssembly.Tag({ parameters: ["i32", "i64", "externref"] });
const ref = {};
let order = "";
let inner;
const payload = [
  {
    valueOf() {
      order += "a";
      return 1;
    },
  },
  {
    valueOf() {
      order += "b";
      payload[2] = null;
      inner = new WebAssembly.Exception(tag, [3, 4n, null]);
      return 2n;
    },
  },
  ref,
];
const outer = new WebAssembly.Exception(tag, payload);
order === "ab" && inner.getArg(tag, 0) === 3 && inner.getArg(tag, 1) === 4n
  && outer.getArg(tag, 0) === 1 && outer.getArg(tag, 1) === 2n
  && outer.getArg(tag, 2) === ref;
