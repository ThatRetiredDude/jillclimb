let a = new BigUint64Array(2), names = "", child = Object.create(a);
Object.defineProperty(child, "0", { value: 1 });
Object.defineProperty(a, "extra", { value: 2, enumerable: true });
for (let k in new Proxy(child, {})) names += k + " ";
names === "1 extra ";
