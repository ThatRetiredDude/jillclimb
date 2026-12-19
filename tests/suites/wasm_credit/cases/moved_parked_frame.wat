(module
  (import "" "" (func $host))
  (func (export "warm")
    block
      block
        block
        end
      end
    end)
  (func (export "f")
    call $g
    call $host)
  (func $g
    call $h
    unreachable)
  (func $h))
