const f = new Intl.ListFormat("es-ES");
const u = new Intl.ListFormat("es", { type: "unit", style: "short" });
const o = new Intl.ListFormat("es", { type: "disjunction" });
const parts = f.formatToParts(["agua", "hielo", "Hijos"]);
f.resolvedOptions().locale === "es"
  && parts[1].value === ", " && parts[3].value === " e "
  && f.format(["sal", "HIELO"]) === "sal y HIELO"
  && f.format(["sal", "hIa"]) === "sal y hIa"
  && f.format(["tos", "hi\uD800"]) === "tos e hi\uD800"
  && f.format(["sal", "\uD869"]) === "sal y \uD869"
  && u.format(["agua", "Inés"]) === "agua e Inés"
  && u.format(["agua", "tos", "Inés"]) === "agua, tos, Inés"
  && o.format(["uno", "Otros"]) === "uno u Otros"
  && o.format(["ayer", "Hoy"]) === "ayer u Hoy"
  && o.format(["7", "8"]) === "7 u 8"
  && o.format(["10", "11"]) === "10 u 11"
  && o.format(["10", "11 mil"]) === "10 u 11 mil"
  && o.format(["10", "111"]) === "10 o 111"
  && o.format(["10", "11\uD800"]) === "10 o 11\uD800";
