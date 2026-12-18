let inside = false;
let source = {
  0: 42,
  get length() {
    if (inside) return 0;
    inside = true;
    return it.next().done ? 1 : 0;
  },
};
let it = Array.prototype.values.call(source);
let first = it.next();
!first.done && first.value === 42 && it.next().done;
