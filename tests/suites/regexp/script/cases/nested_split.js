const re = new RegExp("x");
let depth = 0, okay = true;
RegExp.prototype.exec = function(s) {
  if (this.lastIndex === 0) {
    this.lastIndex = 1;
    return { length: 2, 1: depth };
  }
  if (depth < 32) {
    depth++;
    const inner = re[Symbol.split](s);
    okay = okay && inner[1] === depth && inner[2] === "b";
    depth--;
  }
  return null;
};
let out;
try {
  out = re[Symbol.split]("ab");
} catch (e) {
  okay = false;
}
okay && out[0] === "" && out[1] === 0 && depth === 0;
