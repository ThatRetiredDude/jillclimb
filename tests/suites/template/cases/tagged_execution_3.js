let f = s => s;
let a = f`\uD800${0}\xZ`;
a[0] === "\uD800" && a[1] === undefined && a.raw[1] === "\\xZ";
