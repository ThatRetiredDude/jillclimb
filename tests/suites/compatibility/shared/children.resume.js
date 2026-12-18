// The arrays, globals and counters must still belong to the defining realm.
const a = left.foreign(), b = right.foreign();
closed.next().then(step => {
  finished = step.done && step.value === undefined;
});
a[0] === right && b[0] === left && a[1] === 2 && b[1] === 1
  && a instanceof right.Array && b instanceof left.Array
  && !(a instanceof Array);
