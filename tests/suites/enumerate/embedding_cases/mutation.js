let t = { first: 1, second: 2 }, p = new Proxy(t, {}), seen = "";
for (let key in p) {
  seen += key + " ";
  if (key === "first") {
    delete t.second;
    t.third = 3;
  }
}
seen === "first ";
