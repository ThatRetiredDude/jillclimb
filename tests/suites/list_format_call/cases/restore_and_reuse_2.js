f === a && a.format(items) === "x, y, or z" && p[3].value === ", or "
  && f.resolvedOptions().style === "short" && named === b
  && b.format(items) === "x、y和z" && named.format("xy") === "x、y"
  && b.resolvedOptions().locale === "zh-TW";
