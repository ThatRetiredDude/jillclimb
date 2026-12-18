const inner = g.throw(first);
const read = inner.value;
!inner.done && read() === first;
