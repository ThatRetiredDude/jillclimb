const base = new Intl.Locale("en", options);
const transformed = Intl.getCanonicalLocales("en-t-fr-" + v);
reads === 1 && base.toString().startsWith("en-10000-")
  && transformed[0].startsWith("en-t-fr-10000-")
  && names.of("en-" + v).startsWith("en-10000-");
