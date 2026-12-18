const s = new Intl.Segmenter("el-GR", { granularity: "sentence" });
const input = "Α. 1; α\u037e Ω.";
const greek = s.segment(input), cursor = greek[Symbol.iterator]();
const english = new Intl.Segmenter("en", { granularity: "sentence" });
english.segment(input).containing(3).segment === input
  && cursor.next().value.segment === "Α. "
  && cursor.next().value.segment === "1; ";
