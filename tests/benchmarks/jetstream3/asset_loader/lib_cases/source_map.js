const jsMap = JSON.parse(JetStream.preload["source-map.min-0.5.7.js.map"]);
(0, eval)(
  jsMap.sourcesContent[jsMap.sources.indexOf("webpack:///source-map.min.js")],
);
globalThis.sourceMap.SourceMapConsumer.initialize = () => {};
