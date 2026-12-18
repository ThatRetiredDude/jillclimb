let order = "";
const list = Proxy.revocable([], {
  get(t, k) {
    order += k;
    if (k === "length")
      return {
        valueOf() {
          order += "V";
          return 2.9;
        },
      };
    return k === "0" ? "y" : "x";
  },
});
const space = new Number(0);
space.valueOf = function() {
  order += "S";
  list.revoke();
  return 0;
};
const data = new Proxy([], {
  get(t, k) {
    order += k;
    if (k === "length") return 2;
    if (k === "1") return { x: 1, z: 3, y: 2 };
  },
});
JSON.stringify(data, list.proxy, space) === "[null,{\"y\":2,\"x\":1}]"
  && order === "lengthV01StoJSONlength01";
