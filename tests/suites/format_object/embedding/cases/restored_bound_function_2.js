display === saved.f && display === fmt.format
  && saved.g !== display && saved.g === date.format && saved.g(0) === "1/1/1970"
  && fmt.resolvedOptions().locale === "en-US-u-nu-mathbold"
  && regional.resolvedOptions().locale === "en-IN-u-nu-mathbold"
  && saved.regional === regional.format
  && saved.regional(1234567n) === "𝟏𝟐,𝟑𝟒,𝟓𝟔𝟕"
  && saved.f(saved.x) === "𝟏𝟐,𝟑𝟒𝟓.𝟎𝟎"
  && saved.f("1234.325") === "𝟏,𝟐𝟑𝟒.𝟑𝟐";
