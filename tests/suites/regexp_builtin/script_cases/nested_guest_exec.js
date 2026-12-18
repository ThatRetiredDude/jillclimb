const re = new RegExp("7");
let remaining = 48;
re.exec = function(s) {
  if (remaining === 0) return RegExp.prototype.exec.call(re, s);
  remaining -= 1;
  if (re.test(s)) return {};
  return null;
};
let hit = false;
try {
  hit = re.test(7);
} catch (e) {
  hit = false;
}
hit && remaining === 0;
