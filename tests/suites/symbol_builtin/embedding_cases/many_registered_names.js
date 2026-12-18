const prefix = "\uDC00" + "label/", data = Object.create(null);
for (let n = 0; n < 1024; ++n) data[Symbol.for(prefix + n)] = n;
const keys = Object.getOwnPropertySymbols(new Proxy(data, {}));
keys.length === 1024 && keys[0] === Symbol.for(prefix + 0)
  && data[keys[512]] === 512 && keys[1023] === Symbol.for(prefix + 1023)
  && Symbol.keyFor(keys[512]) === prefix + 512;
