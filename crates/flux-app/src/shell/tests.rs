
use super::*;

#[core::prelude::v1::test]
fn end_position_handles_ascii_unicode_and_multiline() {
    assert_eq!(end_position(""), InputPosition::new(0, 0));
    assert_eq!(
        end_position("oi @claude/sonnet "),
        InputPosition::new(0, 18)
    );
    assert_eq!(
        end_position("linha 1\n@plugin-flux "),
        InputPosition::new(1, 13)
    );
    assert_eq!(end_position("🚀 @codex "), InputPosition::new(0, 10));
}
