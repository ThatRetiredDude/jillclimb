var a = new Uint8Array([1, 2, 3, 4]), log = "";
function select(method) {
  var end = {
    valueOf() {
      log += "e";
      return this.index;
    },
  };
  var args = [{
    valueOf() {
      log += "s";
      args[1] = {
        valueOf() {
          throw 1;
        },
      };
      end.index = 3;
      return 1;
    },
  }, end];
  return Reflect.apply(a[method], a, args).join();
}
select("slice") === "2,3" && select("subarray") === "2,3" && log === "sese";
