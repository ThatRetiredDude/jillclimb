const f = new Intl.ListFormat("en-US-u-ca-japanese");
const a = ["\uD800", "", "🦆"];
const p = f.formatToParts(a);
const r = f.resolvedOptions();
const pair = f.formatToParts(["", ""]);
Object.keys(r).join() === "locale,type,style"
  && r.locale === "en-US" && r.type === "conjunction" && r.style === "long"
  && r !== f.resolvedOptions() && p.length === 5
  && p[0].value === a[0] && p[2].type === "element" && p[2].value === ""
  && Object.keys(p[1]).join() === "type,value"
  && p[1].type === "literal" && p[1].value === ", " && p[3].value === ", and "
  && p[4].value === a[2] && p[0] !== f.formatToParts(a)[0]
  && pair.length === 3 && pair[0] !== pair[2]
  && f.format(a) === "\uD800, , and 🦆" && f.format() === ""
  && f.formatToParts(undefined).length === 0
  && f.formatToParts([""]).length === 1
  && f.format("x🦆") === "x and 🦆";
