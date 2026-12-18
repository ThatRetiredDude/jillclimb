failed.next().done && next.call(failed).done && closes === 0
  && close.call(keyed).done && close.call(keyed).done && closes === 1
  && keyed.next.call(indexed).value[0] === 5
  && keyed.next().done && indexed.next().done && empty.next().done;
