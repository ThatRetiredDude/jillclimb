let source = "xyz".repeat(7);
const right = source.slice(4, 13);
const left = source.slice(1, 8);
const long = source.slice(1, 15);
source = null;
const bytes = new Uint8Array([42]);
new Uint8Array(2);
for (let i = 1; i < 100; ++i) BigInt(i);
(() => {
  if (right !== "yzxyzxyzx" || left !== "yzxyzxy" || long !== "yzxyzxyzxyzxyz") {
    throw new Error("overlapping views changed");
  }
  return BigInt(bytes[0]);
});
