(module
  (import "" "" (func $f))
  (func (export "run")
    call $f
    unreachable))
