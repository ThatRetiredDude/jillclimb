// Each probe consumes state, so replaying a probe or a completed job is visible.
(function() {
  if (trace !== "start/queued") return "unexpected promise jobs";
  if (
    !(counter instanceof Counter && counter instanceof Derived
      && bound() === 40 && counter.step(2) === 42)
  ) return "class or bound method";
  if (
    !(graph.self === graph && graph.counter === counter && proxy.alias === graph
      && proxy.value === 9 && next() === 10)
  ) return "cycle, proxy or closure";
  if (
    !(symbol === Symbol.for("shared") && Object.is(graph[symbol], -0)
      && entries.get(counter) === graph && iterator.next().value === proxy
      && iterator.next().done && set.has(counter) && set.size === 2)
  ) return "collections";
  view.setUint16(0, 0x1234);
  if (!(view.buffer === bytes.buffer && bytes.join() === "1,18,52,4"))
    return "views";
  if (
    1 in sparse || !(2 in sparse) || !Number.isNaN(sparse[3])
    || sparse[4] !== Infinity
  ) return "array holes or numbers";
  if (
    !(pattern.lastIndex === 4 && pattern.exec("one1 two2").groups.name === "two"
      && pattern.lastIndex === 9)
  ) return "regexp state";
  if (
    !(text.length === 4 && text.charCodeAt(1) === 0xd800
      && text.codePointAt(2) === 0x1f680 && big === 4722366482869645213699n)
  ) return "text or bigint";
  if (
    !(stamp.toISOString() === "2000-01-02T03:04:05.000Z"
      && format.format(1234.5) === "1,234.50")
  ) return "date or number format";
  if (
    !(failure instanceof TypeError && failure.message === "bad"
      && failure.cause === graph)
  ) return "error metadata";
  if (
    sequence.next(2).value !== 42 || closed || !sequence.return().done
    || !closed
  )
    return "generator continuation";
  release(2);
  release(99);
  return true;
})();
