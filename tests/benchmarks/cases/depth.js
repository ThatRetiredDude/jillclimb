function depth(n) {
  return n === 0 ? 0 : 1 + depth(n - 1);
}
const calls = 1025, containers = 1025, grammar = 8193;
const nested = "[".repeat(containers) + "0" + "]".repeat(containers);
Date.now() === Date.UTC(2020, 0, 1) && typeof WebAssembly === "undefined"
  && depth(calls) === calls && Array.isArray(JSON.parse(nested))
  && eval("(".repeat(grammar) + "1" + ")".repeat(grammar)) === 1;
