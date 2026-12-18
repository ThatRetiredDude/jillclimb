// The two writes test that the deleted argument no longer aliases its binding.
live.args[0] = 40;
live.args[1] = 90;
const second = rows.next().value, window2 = windows.next().value;
const again = sites();
stack.dispose();
moved.dispose();
moved.dispose();
live.read().join() === "40,20" && live.bump() === 41 && live.args[0] === 41
  && second[key] === amount && second.id === 2 && rows.next().done
  && window2[0] === amount && window2[1] === item && window2[2] === 4
  && windows.next().done
  && weak.get(ref.deref()) === key && registry.unregister(key)
  && !registry.unregister(key)
  && again[0] === templates[0] && again[1] === templates[1]
  && again[0] !== again[1]
  && again[0][0] === "x\ny" && again[0].raw[0] === "x\\ny"
  && Object.isFrozen(again[0])
  && part + "!" === "ft\uD800ri!" && original === "left\uD800right"
  && elapsed.toString() === "P1Y2M3W4DT5H6M7.00800901S"
  && trace === "dau" && moved.disposed;
