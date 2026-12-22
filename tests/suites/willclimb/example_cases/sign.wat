(module
  (func (export "abs") (param f32) (result f32)
    local.get 0
    f32.abs)
  (func (export "neg") (param f32) (result f32)
    local.get 0
    f32.neg)
  (func (export "sign") (param f32) (result f32)
    f32.const 1
    local.get 0
    f32.copysign)
  (func (export "magnitude") (param f32) (result f32)
    local.get 0
    f32.const -1
    f32.copysign)
  (func (export "vector_abs") (param f32) (result f32)
    local.get 0
    f32x4.splat
    f32x4.abs
    f32x4.extract_lane 1)
  (func (export "vector_neg") (param f32) (result f32)
    local.get 0
    f32x4.splat
    f32x4.neg
    f32x4.extract_lane 2))
