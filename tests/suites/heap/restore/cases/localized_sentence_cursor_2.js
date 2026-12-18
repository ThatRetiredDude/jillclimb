s.resolvedOptions().locale === "el"
  && greek.containing(7).index === 6
  && cursor.next().value.segment === "α\u037e "
  && cursor.next().value.index === 9 && cursor.next().done;
