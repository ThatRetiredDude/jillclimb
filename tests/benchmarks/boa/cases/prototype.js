ok = false;
var proto = Object.getPrototypeOf(/./);
var exec = proto.exec;
var calls = 0, schemes = 0, hostUnits = 0;
proto.exec = function(input) {
  var m = exec.call(this, input);
  if (++calls <= 6511) {
    if (m !== null) throw new Error("unexpected prefix match");
  } else {
    if (m === null || m.index !== 0 || m[0] !== input || m.length !== 12)
      throw new Error("invalid URL match");
    if (m[3] !== undefined) {
      schemes++;
      hostUnits += m[4].length;
    }
    if (calls === 6511 + 1844) {
      proto.exec = exec;
      ok = schemes === 1583 && hostUnits === 25753;
    }
  }
  return m;
};
