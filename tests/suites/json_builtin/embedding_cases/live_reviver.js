let order = 0;
const text = {
  toString: function() {
    order = 1;
    return "{\"x\":1,\"y\":2,\"x\":1e2}";
  },
};
const obj = JSON.parse(text, function(k, v, ctx) {
  if (k === "x") {
    order = order * 10 + 2;
    if (v !== 100 || ctx.source !== "1e2") throw 1;
    this.y = 3;
    return JSON.parse(JSON.stringify([v]))[0];
  }
  if (ctx.source !== undefined) throw 2;
  if (k === "y") {
    order = order * 10 + 3;
    if (v !== 3) throw 3;
    return undefined;
  }
  order = order * 10 + 4;
  return v;
});
order === 1234 && obj.x === 100 && !("y" in obj);
