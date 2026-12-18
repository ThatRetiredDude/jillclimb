let log = "";
function input(n) {
  return {
    next() {
      log += n;
      return { value: n, done: n === 2 };
    },
    get return() {
      log += "r" + n;
      return function() {
        throw n;
      };
    },
  };
}
const h = Iterator.zip([input(1), input(2), input(3)]);
let thrown;
try {
  h.next();
} catch (e) {
  thrown = e;
}
thrown === 3 && log === "12r3r1" && h.next().done && h.return().done;
