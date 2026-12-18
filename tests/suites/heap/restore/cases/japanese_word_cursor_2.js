const item = cursor.next().value;
s.resolvedOptions().locale === "ja" && item.segment === han
  && item.isWordLike && item.index === kana.length
  && words.containing(7).index === item.index
  && cursor.next().value.segment === "\r\n"
  && cursor.next().value.segment === "カタ" && cursor.next().done;
