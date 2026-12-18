const f = new Intl.DisplayNames("fr", { type: "language" });
let n = 80;
const code = {
  toString() {
    if (--n > 0 && f.of(code) !== "anglais britannique (latin)") throw n;
    return "en-Latn-UK";
  },
};
f.of(code) === "anglais britannique (latin)" && n === 0;
