let o = {};
!Reflect.setPrototypeOf(o, o) && Reflect.getPrototypeOf(o) === Object.prototype;
