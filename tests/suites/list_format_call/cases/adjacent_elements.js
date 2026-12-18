const f = new Intl.ListFormat("zh", { type: "unit" });
const items = ["\uDBFF", "", "\uDFFF"];
const p = f.formatToParts(items);
p.length === 3 && f.format(items) === "\uDBFF\uDFFF"
  && p.every((part, i) => part.type === "element" && part.value === items[i])
  && p[0] !== p[1] && p[1] !== p[2]
  && new Intl.ListFormat("zh-TW", { type: "unit" }).format("ab") === "a b"
  && new Intl.ListFormat("ja", { type: "disjunction" }).format("abc")
    === "a、b、またはc";
