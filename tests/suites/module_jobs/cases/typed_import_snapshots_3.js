let result;
Promise.all([
  import("dep", { with: { type: "\uD800" } }),
  import("dep"),
  import("dep", { with: { type: "\uD800" } }),
]).then(([a, b, c]) => {
  result = a !== b && a === c;
});
