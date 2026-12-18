result[1] === b.files["lodash-4.17.4.min.js.map"]
  && result[0].length === result[1].length
  && JSON.parse(result[0]).mappings === JSON.parse(result[1]).mappings;
