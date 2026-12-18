var ok = false, trace = "", s = { 0: 7, length: 1 };
function C(n) {
  if (n !== 1) throw 1;
  trace += "C";
  return s;
}
Array.fromAsync.call(C, s, (v, k) => {
  if (v !== 7 || k !== 0) throw 2;
  trace += "M";
  s.length = 0;
  return s;
}).then(v => {
  ok = v === s && s[0] === s && s.length === 1 && trace === "CM";
});
!ok && trace === "C";
