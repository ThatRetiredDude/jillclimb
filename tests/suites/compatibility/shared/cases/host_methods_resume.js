let rejected;
try {
  new read();
} catch (e) {
  rejected = e instanceof TypeError;
}
rejected && read.call({}) === context && Ctor() === context
  && new Ctor() === Ctor && Reflect.construct(Ctor, [], Target) === Target;
