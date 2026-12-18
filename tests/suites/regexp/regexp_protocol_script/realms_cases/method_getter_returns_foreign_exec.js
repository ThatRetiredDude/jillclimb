const F = create(), exec = F.RegExp.prototype.exec;
const rx = /x/;
let reads = 0;
Object.defineProperty(rx, "exec", {
  get() {
    ++reads;
    return exec;
  },
});
const match = rx[Symbol.match]("yx");
let caught = false;
try {
  RegExp.prototype.test.call({ exec }, "x");
} catch (e) {
  caught = e instanceof F.TypeError && !(e instanceof TypeError);
}
match[0] === "x" && match.index === 1 && match instanceof F.Array
  && reads === 1 && caught;
