let seen = "", p = new Proxy({ x: 1, y: 2 }, {}), t = Object.create(p);
Object.defineProperties(t, {
  x: { value: 5 },
  first: { enumerable: true, value: 0 },
});
for (let key in t) seen += key + " ";
seen === "first y ";
