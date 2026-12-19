const calls = [];
const value = {
  toJSON(name) {
    calls.push(name);
    return name;
  },
};
const obj = new Proxy(
  {},
  {
    get(target, key) {
      if (key === "toJSON") return;
      calls.push(key);
      return value;
    },
  },
);
const n = 171827;
const output = JSON.stringify(obj, [n, new Number(n)]);
output === "{\"171827\":\"171827\"}" && calls.join() === "171827,171827";
