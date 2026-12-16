// Every scored JS host must expose the same language behavior in a fresh realm.
(() => {
    function check(ok) {
        if (!ok) throw new Error("unexpected conformance behavior");
    }
    function rangeError(operation) {
        try {
            operation();
        } catch (error) {
            check(error instanceof RangeError);
            return;
        }
        throw new Error("missing range error");
    }

    check(JSON.stringify("\u2028\u2029\ud800") === '"\u2028\u2029\\ud800"');
    check((2000n).toLocaleString("en") === "2,000");
    check([{ toLocaleString() { return arguments.length; } }].toLocaleString() === "2");
    check(!("dispose" in AsyncDisposableStack.prototype));
    check(!("map" in Array) && !("toSource" in Object.prototype));
    check(eval("new (class { value = 42 })().value") === 42);
    check(Function("return /./v.unicodeSets")());
    check(Date.now() === 0 && Date.now() === 1);
    check(Math.random() > 0 && Math.random() < 1);

    rangeError(function recurse() { return 1 + recurse(); });
    rangeError(() => JSON.parse("[".repeat(1025) + "0" + "]".repeat(1025)));
    rangeError(() => eval("let " + "[".repeat(12000) + "x" + "]".repeat(12000) + " = [];"));
    return true;
})()
