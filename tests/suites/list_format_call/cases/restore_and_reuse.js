const f = new Intl.ListFormat("zz", { type: "disjunction", style: "short" });
const a = f;
const items = ["x", "y", "z"];
const p = a.formatToParts(items);
const named = new Intl.ListFormat("zh-TW-u-ca-roc", { style: "narrow" });
const b = named;
