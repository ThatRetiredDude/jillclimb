// The parked call must return through the original eval closure exactly once.
const tail = iterator.next();
tail.done && iterator.next().done && closed === 1
  && tail.value[0] === "\u{F0000}\uD800" && tail.value[1] === 42
  && First.read.toString() === text && Second.read.toString() === text
  && !First.read(b) && !Second.read(a) && Second.read(b)[1] === 41
  && generate.toString().includes(body) && head.value.charCodeAt(0) === 0xDFFF;
