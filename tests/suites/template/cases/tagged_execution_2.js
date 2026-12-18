let f = function(s, v) {
  return this === obj && v === obj;
};
let obj = { tag: f };
(obj.tag)`${obj}`;
