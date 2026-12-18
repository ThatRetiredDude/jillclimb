var t = new Float16Array([1.25, 2.5]);
ArrayBuffer.isView(t) && t.at(0) === 1.25;
