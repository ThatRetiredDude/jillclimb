const a = [1];
a.length = 4;
a[3] = 4;
const dense = a.toSpliced();
const empty = a.splice();
const insert = a.splice(-2, undefined, 9);
const removed = a.splice(1);
const rest = a.splice(undefined);
dense.length === 4 && 1 in dense && dense[1] === undefined && 2 in dense
  && empty.length === 0 && insert.length === 0 && removed.length === 4
  && !(0 in removed) && removed[1] === 9 && !(2 in removed)
  && removed[3] === 4 && rest[0] === 1 && a.length === 0;
