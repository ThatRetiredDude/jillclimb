(module
  (import "" "" (func $f))
  (func (export "run")
    block
      call $f
      br 0
    end
    unreachable))
