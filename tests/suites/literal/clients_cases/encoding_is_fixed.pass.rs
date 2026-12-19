//@ check-pass
pub fn cooked(token: jillclimb_literal::Token<'_>) -> Option<u16> {
    token.cooked()?.next()
}
