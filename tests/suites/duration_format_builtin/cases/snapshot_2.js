regional.resolvedOptions().locale === "de-u-nu-thai"
  && regional.format(d) === "๑ Sek."
  && a === f && f instanceof Intl.DurationFormat
  && f.resolvedOptions().locale === "en-u-nu-mathbold"
  && f.format(d) === "𝟎:𝟎𝟎:𝟎𝟏"
  && a.formatToParts(d)[4].value === "𝟎𝟏" && d.toLocaleString("en") === "1 sec";
