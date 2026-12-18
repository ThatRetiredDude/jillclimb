// Cross the two closures so the holder is never the defining realm.
const left = child(), right = child();
const source = "let n = 0; () => [globalThis, ++n]";
left.foreign = right.eval(source);
right.foreign = left.eval(source);
left.foreign();

// Keep a completed async generator live after draining its final request.
let runs = 0, finished = false;
async function* once() { runs++; }
const closed = once();
closed.next();
