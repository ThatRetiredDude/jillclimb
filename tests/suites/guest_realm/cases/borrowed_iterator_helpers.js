const g = child().global, h = child().global;
const methods = h.Iterator.prototype.map.call([].values(), x => x);
function verify(make, row) {
  const it = make([1].values());
  Object.setPrototypeOf(it, null);
  const item = methods.next.call(it);
  const end = methods.next.call(it);
  if (
    item.done || !end.done
    || Object.getPrototypeOf(item) !== g.Object.prototype
    || Object.getPrototypeOf(end) !== h.Object.prototype
    || (row && Object.getPrototypeOf(item.value) !== g.Array.prototype)
  )
    return false;
  for (const started of [false, true]) {
    const src = {
      next() {
        return { value: 2 };
      },
      return() {
        return null;
      },
    };
    const active = make(src);
    if (started) methods.next.call(active);
    try {
      methods.return.call(active);
      return false;
    } catch (e) {
      if (Object.getPrototypeOf(e) !== (started ? g : h).TypeError.prototype)
        return false;
    }
    if (!methods.next.call(active).done) return false;
  }
  return true;
}
verify(src => g.Iterator.prototype.map.call(src, x => x), false)
  && verify(src => g.Iterator.zip([src]), true)
  && verify(src => g.Iterator.prototype.chunks.call(src, 1), true);
