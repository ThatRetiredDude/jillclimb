// Every scored JS host must expose the same language behavior in a fresh realm.
(() => {
  function check(ok) {
    if (!ok) throw new Error("unexpected conformance behavior");
  }

  check(JSON.stringify("\u2028\u2029\ud800") === "\"\u2028\u2029\\ud800\"");
  check((2000n).toLocaleString("en") === "2,000");
  check(
    [{
      toLocaleString() {
        return arguments.length;
      },
    }].toLocaleString() === "2",
  );
  check(!("dispose" in AsyncDisposableStack.prototype));
  check(!("map" in Array) && !("toSource" in Object.prototype));
  check(eval("new (class { value = 42 })().value") === 42);
  check(Function("return /./v.unicodeSets")());
  check(Date.now() === 0 && Date.now() === 1);
  check(Math.random() > 0 && Math.random() < 1);

  // Exercise each host past the old catchable depth limits.
  const calls = 1025, containers = 1025, grammar = 8193;
  function depth(n) {
    return n === 0 ? 0 : 1 + depth(n - 1);
  }
  check(depth(calls) === calls);
  check(
    Array.isArray(
      JSON.parse("[".repeat(containers) + "0" + "]".repeat(containers)),
    ),
  );
  check(eval("(".repeat(grammar) + "42" + ")".repeat(grammar)) === 42);
  return true;
})();
