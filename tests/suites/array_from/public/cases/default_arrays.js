let s = Array.from("a🦭b"), a = Array.from({ length: 2, 1: "x" });
let n = Array.of(5);
s.length === 3 && s[1] === "🦭" && a.length === 2 && Object.hasOwn(a, 0)
  && a[0] === undefined && a[1] === "x" && n.length === 1 && n[0] === 5;
