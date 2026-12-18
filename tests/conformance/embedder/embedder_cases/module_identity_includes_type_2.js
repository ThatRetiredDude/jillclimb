import * as a from "./dep.js" with { type: "text" };
import * as b from "./dep.js" with { "t\u0079pe": "te\u0078t" };
import * as c from "./other.js" with { type: "text" };
import * as js from "./dep.js";
if (
  a !== b || a === c || a === js || a.default !== c.default
  || a.default !== "globalThis.ran = 1; export default 23;"
  || js.default !== 23 || globalThis.ran !== 1
) throw 1;
