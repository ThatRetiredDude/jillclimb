let a = Array.prototype.toReversed.call("ab");
let b = Array.prototype.with.call("abc", 1, true);
a[0] === "b" && a[1] === "a" && b[0] === "a" && b[1] === true && b[2] === "c";
