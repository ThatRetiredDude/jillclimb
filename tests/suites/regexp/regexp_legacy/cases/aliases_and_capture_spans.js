const C = RegExp, subject = "\uD800abcdefghi🐛\uDC00";
if (!/(a)(b)(c)(d)(e)(f)(g)(h)(i)(🐛)/u.test(subject)) throw 1;
if (
  C.input !== subject || C.$_ !== subject
  || C.lastMatch !== "abcdefghi🐛" || C["$&"] !== C.lastMatch
  || C.lastParen !== "🐛" || C["$+"] !== C.lastParen
  || C.leftContext !== "\uD800" || C["$\x60"] !== C.leftContext
  || C.rightContext !== "\uDC00" || C["$'"] !== C.rightContext
) throw 2;
for (let i = 1; i <= 9; ++i) {
  if (C["$" + i] !== subject[i]) throw 3;
}
C.$_ = null;
const saved = !/x/.test(subject) && C.input === "null"
  && C.lastParen === "🐛" && C.$9 === "i" && C.leftContext === "\uD800";
const result = /(?<=(🐛))(b)(?=(🐜))/u.exec("🐛b🐜");
saved && result.index === 2 && C.input === "🐛b🐜" && C.lastMatch === "b"
  && C.$1 === "🐛" && C.$2 === "b" && C.$3 === "🐜" && C.$4 === ""
  && C.lastParen === "🐜" && C.leftContext === "🐛" && C.rightContext === "🐜";
