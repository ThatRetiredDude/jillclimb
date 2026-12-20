if (Widget.name !== "Widget" || Widget.length !== 1) throw 1;
if (Object.hasOwn(Widget, "prototype")) throw 2;
if (Object.getPrototypeOf(Widget) !== Function.prototype) throw 3;
// The host checks its original parent and echoes the receiver or new target.
const receiver = {};
if (Widget.call(receiver, globalThis) !== receiver) throw 4;
if (new Widget(globalThis) !== Widget) throw 5;
function Other() {}
if (Reflect.construct(Widget, [globalThis], Other) !== Other) throw 6;
if (plain(5) !== 5 || Widget(5) !== 5) throw 7;
// Only the opted-in binding accepts new, and it must return an object.
for (const create of [() => new plain(globalThis), () => new Widget(5)]) {
  try {
    create();
    throw 8;
  } catch (error) {
    if (!(error instanceof TypeError)) throw error;
  }
}
Widget;
