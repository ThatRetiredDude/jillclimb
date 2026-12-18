// The first two imports must share the parked evaluation and namespace.
globalThis.gate = Promise.withResolvers();
globalThis.starts = 0;
globalThis.trace = "";
let first, second;
import("parked").then(m => { first = m; trace += "A"; });
import("parked").then(m => { second = m; trace += "B"; });
import("ready").then(m => { if (m.n === 3) trace += "R"; });
