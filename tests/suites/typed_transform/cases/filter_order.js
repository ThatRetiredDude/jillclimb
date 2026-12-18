var a = new Int16Array([7, 8, 9]), receiver = {}, o = {}, trace = "";
a.constructor = null;
o[Symbol.species] = function(n) {
  trace += n;
  return new Int32Array([0, 0, 10]);
};
var b = a.filter(function(x, i, source) {
  if (this !== receiver || source !== a || arguments.length !== 3) throw 1;
  trace += i;
  a[i] = 0;
  if (i === 2) a.constructor = o;
  if (i === 1) return 0;
  return {
    valueOf() {
      throw 2;
    },
  };
}, receiver);
trace === "0122" && b[0] === 7 && b[1] === 9 && b[2] === 10 && a[0] === 0;
