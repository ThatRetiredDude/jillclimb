let t = Object.create(null), seen = "";
t.own = 0;
let p = new Proxy({ added: 1 }, {});
for (let key in t) {
  seen += key + " ";
  if (key === "own") Object.setPrototypeOf(t, p);
}
seen === "own added ";
