(module
  (type $read (func (result i32)))
  (import "m" "g" (global (ref $read)))
  (import "m" "n" (global i32)))
