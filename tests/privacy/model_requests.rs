//! Emails, phone and card numbers, Discord IDs and links don't reach the model, and come back only for people
//! who could already see them.

use dobby_app::agent::{PatternRedactor, redaction_scope};
use dobby_core::redaction::Audience;
use dobby_testkit::TestApp;

#[test]
fn private_values_stay_on_the_machine() {
    let private = [
        "robin@example.org",
        "206-555-0123",
        "4111 1111 1111 1111",
        "123456789012345678",
        "example.org/form",
    ];
    let text = "Robin (robin@example.org, 206-555-0123, 4111 1111 1111 1111) asked <@123456789012345678> \
                to open https://example.org/form";
    let asker = Audience::Person(TestApp::OFFICER);
    let mut scope = redaction_scope().unwrap();
    let sent = scope.redact(&PatternRedactor::new().unwrap(), text, &[asker]).unwrap();
    for value in private {
        assert!(!sent.as_str().contains(value), "{value} was sent");
    }
    assert_eq!(scope.restore(sent.as_str(), asker).unwrap(), text);
    assert!(scope.restore(sent.as_str(), Audience::Channel(TestApp::CHANNEL)).is_err());
    // Another request doesn't know these placeholders.
    assert!(redaction_scope().unwrap().restore(sent.as_str(), asker).is_err());
}
