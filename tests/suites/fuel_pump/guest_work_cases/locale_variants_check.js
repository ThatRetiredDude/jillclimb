new Intl.Locale(tag).language === "en"
  && Intl.getCanonicalLocales(tag).length === 1
  && rejects(t => new Intl.Locale(t)) && rejects(Intl.getCanonicalLocales);
