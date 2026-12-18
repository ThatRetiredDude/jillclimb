function names(type, style) {
  return new Intl.DisplayNames("en-u-ca-hebrew", { type: type, style: style });
}
var lang = names("language"), reg = names("region"), cur = names("currency");
var us = new Intl.DisplayNames("EN-us-u-ca-hebrew", { type: "language" });
var cal = names("calendar"), script = names("script");
var field = names("dateTimeField", "narrow");
var saved = { field: field, lang: lang, of: reg.of };
var ar = new Intl.DisplayNames("ar-EG", { type: "currency", fallback: "none" });
var es = new Intl.DisplayNames("es-419", { type: "region", style: "short" });
var fr = new Intl.DisplayNames("fr", {
  type: "language",
  languageDisplay: "standard",
});
