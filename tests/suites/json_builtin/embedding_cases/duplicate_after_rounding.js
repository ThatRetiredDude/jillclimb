const obj = JSON.parse(
  "{\"n\":9007199254740992,\"\\u006e\":9007199254740993}",
  (k, v, c) => k === "n" ? BigInt(c.source) : v,
);
obj.n === 9007199254740993n;
