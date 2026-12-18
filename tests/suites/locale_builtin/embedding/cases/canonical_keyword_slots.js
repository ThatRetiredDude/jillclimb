const loc = new Intl.Locale("und", { collation: NaN, numberingSystem: NaN });
loc.language === "und" && loc.toString() === "und-u-co-nan-nu-nan"
  && loc.collation === "nan" && loc.getCollations()[0] === "nan"
  && loc.numberingSystem === "nan" && loc.getNumberingSystems()[0] === "nan";
