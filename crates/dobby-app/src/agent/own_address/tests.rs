use super::*;
use crate::agent::PatternRedactor;

#[test]
fn only_a_message_that_gives_the_persons_own_address_counts() {
    let redactor = PatternRedactor::new().unwrap();
    for text in [
        "my email is sam@example.org",
        "My e-mail address: sam@example.org.",
        "Hi Dobby, my email is <sam@example.org>",
        "here’s my new email sam@example.org",
        "Here is my calendar email: **sam@example.org**, thanks!",
        "my email is sam at example dot org",
        "my email is sam@example.org, please send invitations there",
        "my email's sam@example.org",
        "my email is now sam@example.org",
        "my email address is now sam@example.org",
        "My personal email is sam@example.org",
        "my work email is sam@example.org",
        "my school e-mail is sam@example.org",
        "hi Dobby!\nmy email is\nsam@example.org",
    ] {
        assert!(is_given(&redactor, text), "{text}");
    }
    for text in [
        "my email is broken",
        "what is my email?",
        "sam@example.org",
        "Robin's email is robin@example.org",
        "my friend's email is robin@example.org",
        "my email is not sam@example.org",
        "write to robin@example.org that my email is sam@example.org",
        "share the budget with robin@example.org",
        "> my email is sam@example.org",
        "`my email is sam@example.org`",
        "Robin wrote:\nmy email is robin@example.org",
        "hi\n> my email is robin@example.org",
        "my email's broken, write to robin@example.org",
    ] {
        assert!(!is_given(&redactor, text), "{text}");
    }
}
