saved.lang === lang && saved.field === field && saved.of === reg.of
  && us.resolvedOptions().locale === "en-US" && us.of("fr") === "French"
  && lang.resolvedOptions().locale === "en" && lang.of("iw") === "Hebrew"
  && reg.of(419) === "Latin America" && reg.of("Qx") === "QX"
  && cal.of("GREGORY") === "Gregorian Calendar" && script.of("latn") === "Latin"
  && cur.of("uSD") === "US Dollar" && field.of("weekOfYear") === "wk"
  && ar.resolvedOptions().locale === "ar" && ar.of("USD") === "دولار أمريكي"
  && ar.of("QWX") === undefined && es.resolvedOptions().locale === "es"
  && es.of("GB") === "RU" && fr.resolvedOptions().locale === "fr"
  && fr.of("en-UK") === "anglais (Royaume-Uni)";
