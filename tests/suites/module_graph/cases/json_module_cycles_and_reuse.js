early && read() === data && names === "default"
  && Object.getPrototypeOf(data) === Object.prototype
  && Object.keys(data).join() === "__proto__,a,b,x"
  && Object.hasOwn(data, "__proto__") && data.marker === undefined
  && data.__proto__.marker === 42 && data.b === true
  && data.x === "\"; throw 1;//"
  && Array.isArray(data.a) && data.a.length === 5 && data.a[0] === false
  && data.a[1] === null && Object.is(data.a[2], -0) && data.a[3] === Infinity
  && data.a[4][""] === "\u{1f408}\ud800";
