allowed = false;
try {
  Array.prototype.push.call(o, 8);
  false;
} catch (e) {
  e instanceof TypeError && trace === "glengths2" && t.length === 2;
}
