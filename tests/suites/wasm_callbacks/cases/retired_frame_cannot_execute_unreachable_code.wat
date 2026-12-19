(module
  (func (export "run") (result i32)
    block (result i32)
      call $middle
    end)
  (func $middle (result i32)
    call $first)
  (func $first (result i32)
    return_call $second
    i32.const 99
    return)
  (func $second (result i32)
    i32.const 7))
