import * as ns from "1";
let k = Object.keys(ns);
if (
  k.length !== 6 || k[0] !== "" || k[1] !== "10" || k[2] !== "2"
  || k[3] !== "__proto__" || k[4] !== "\u{10000}" || k[5] !== "\ue000"
) throw 1;
if (ns.__proto__ !== 42 || ns[2] !== 42 || ns[""] !== 42) throw 2;
