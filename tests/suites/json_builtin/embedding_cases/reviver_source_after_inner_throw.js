const sentinel = {};
let seen = "";
JSON.parse(
  "{\"a\":5,\"\\u0062\":1e0,\"b\":1.00,\"c\":{\"v\":1},\"z\":-0}",
  function(k, v, ctx) {
    if (k === "a") {
      try {
        JSON.stringify([{
          toJSON() {
            throw sentinel;
          },
        }]);
        throw 1;
      } catch (e) {
        if (e !== sentinel) throw e;
      }
      this.c = { v: 1 };
      this.z = 0;
    }
    seen += k + "=" + (Object.hasOwn(ctx, "source") ? ctx.source : "?") + ",";
    return v;
  },
);
seen === "a=5,b=1.00,v=?,c=?,z=?,=?,";
