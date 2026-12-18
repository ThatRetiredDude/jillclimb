f === aliases[0] && f.format === aliases[1]
  && f.resolvedOptions().locale === "en-u-nu-mathbold"
  && aliases[1].call(f, -2, "years") === "𝟐y ago"
  && f.formatToParts(1, "days")[0].value === "tomorrow"
  && aliases[2] === g && g.resolvedOptions().locale === "de-u-nu-thai"
  && aliases[1].call(g, -2, "days") === "vorgestern"
  && g.format(2.5, "days") === "in ๒,๕ Tagen"
  && aliases[3] === h && h.resolvedOptions().locale === "sr-Latn-u-nu-thai"
  && aliases[1].call(h, -22, "months") === "pre ๒๒ meseca";
