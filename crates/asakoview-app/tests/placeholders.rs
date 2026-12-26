#[path = "../placeholders.rs"]
mod placeholders;
use placeholders::slots;

#[test]
fn translation_may_reorder_but_not_drop_or_duplicate_arguments() {
    assert_eq!(slots("{{}} {name} {} {name}"), slots("{} {name}{name}"));
    assert_ne!(slots("{} {}"), slots("{}"));
    assert_ne!(slots("{a} {a} {b}"), slots("{a} {b} {b}"));
    assert_ne!(slots("{e:#}"), slots("{e}"));
}
