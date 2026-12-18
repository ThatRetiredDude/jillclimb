half.round({ smallestUnit: "month", relativeTo: start }).months === 1
  && half.round({
    smallestUnit: "month",
    relativeTo: start,
    roundingMode: "halfEven",
  }).blank;
