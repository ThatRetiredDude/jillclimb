const g = child().global, h = child().global;
function verify(it, next, creator, pair) {
  Object.setPrototypeOf(it, null);
  const first = next.call(it);
  const last = next.call(it);
  const again = next.call(it);
  return !first.done && last.done && again.done
    && Object.getPrototypeOf(first) === creator.Object.prototype
    && (!pair || Object.getPrototypeOf(first.value) === creator.Array.prototype)
    && Object.getPrototypeOf(last) === h.Object.prototype
    && Object.getPrototypeOf(again) === h.Object.prototype;
}
verify(
  g.Map.prototype.entries.call(new Map([[1, 2]])),
  new h.Map().entries().next,
  g,
  true,
)
  && verify(
    g.Set.prototype.entries.call(new Set([3])),
    new h.Set().entries().next,
    g,
    true,
  )
  && verify(
    g.String.prototype[Symbol.iterator].call("x"),
    h.String.prototype[Symbol.iterator].call("").next,
    g,
    false,
  )
  && verify(
    g.Array.prototype.entries.call([4]),
    new h.Array().entries().next,
    h,
    true,
  );
