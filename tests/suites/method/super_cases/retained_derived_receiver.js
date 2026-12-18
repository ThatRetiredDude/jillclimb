let absent = false;
try {
  handles.get();
} catch (e) {
  absent = e instanceof ReferenceError;
}
const receiver = handles.bind();
absent && receiver.target === Child && receiver instanceof Child
  && receiver === handles.get() && handles.read() === 1 && bases === 1;
