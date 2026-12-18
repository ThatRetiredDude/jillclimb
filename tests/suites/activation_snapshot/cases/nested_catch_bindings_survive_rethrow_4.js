const outer = g.next();
const write = outer.value;
let previous;
Promise.resolve(second).then(v => {
  previous = write(v);
});
!outer.done && previous === undefined && read() === first;
