const options = { granularity: "word" };
const s = new Intl.Segmenter("ja-JP", options);
const kana = "ひ\u3099\u{1b132}", han = "東\u2060\u{20000}〇〻々a";
const input = kana + han + "\r\nカタ";
const words = s.segment(input), cursor = words[Symbol.iterator]();
const english = new Intl.Segmenter("en", options);
Intl.Segmenter.supportedLocalesOf("ja-JP")[0] === "ja-JP"
  && english.segment(input).containing(3).index === 2
  && cursor.next().value.segment === kana;
