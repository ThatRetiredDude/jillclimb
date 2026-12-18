let duplicate = false;
try {
  handles.bind();
} catch (e) {
  duplicate = e instanceof ReferenceError;
}
duplicate && receiver === handles.get() && handles.read() === 1
  && bases === 2 && fields === 1;
