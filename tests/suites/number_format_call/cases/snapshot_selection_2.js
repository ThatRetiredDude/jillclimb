var rules = holder.p;
holder.regional === regional && regional.resolvedOptions().locale === "pt-PT"
  && holder.percent.resolvedOptions().locale === "tr"
  && holder.percent.format("-0") === "-%0"
  && holder.currency.resolvedOptions().locale === "ar-SS"
  && holder.currency.format === holder.bound
  && holder.bound(-2n) === "\u061c-\u200f٢٫٠٠\u00a0£"
  && holder.years.format(3, "years") === "خلال ٣ سنوات"
  && holder.duration.format({ hours: 3 }) === "٣ ساعات"
  && holder.list.format(["X", "Y"]) === "X ve Y"
  && regional.select(0) === "other" && regional.select(1000000) === "many"
  && rules === formatter && rules.resolvedOptions().roundingIncrement === 25
  && rules.select(holder.large) === "few"
  && rules.selectRange("-1.99", "2.24") === "two"
  && rules.selectRange("1.99", "2.24") === "other";
