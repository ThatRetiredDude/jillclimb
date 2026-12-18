var v = 0,
  obj = {
    get then() {
      v++;
      return function(resolve, reject) {
        v++;
        resolve(40);
        reject(9);
      };
    },
  };
async function f() {
  var n = await obj;
  v += n;
}
f();
v;
