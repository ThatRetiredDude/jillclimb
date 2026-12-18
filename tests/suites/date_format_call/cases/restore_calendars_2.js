bound === fmt.format && fmt.resolvedOptions().locale === locale
  && bound(0) === "𝟏𝟎/𝟐𝟐/𝟏𝟑𝟖𝟗 AH"
  && civil.resolvedOptions().locale === "en-u-hc-h24-nu-mathbold"
  && civil.resolvedOptions().calendar === "islamic-civil"
  && ethiopic.resolvedOptions().calendar === "ethioaa"
  && regional.resolvedOptions().locale === "de-AT-u-nu-mathbold"
  && display === regional.format && display(0) === "𝟏. Jänner";
