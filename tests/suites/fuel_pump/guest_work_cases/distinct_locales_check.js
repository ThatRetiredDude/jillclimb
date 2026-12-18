const names = Intl.getCanonicalLocales(tags);
names.length === 64 && names[0] === "en-x-0"
  && names[63] === "en-x-63" && reads === 1;
