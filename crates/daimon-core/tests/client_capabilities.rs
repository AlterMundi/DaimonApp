//! What a client can do decides, not which one it is (#1787).

use daimon_core::client::{ClientId, Place};
use daimon_core::model::{ReturnAddress, Surface};

fn other() -> Surface {
    Surface::Client(ClientId::new("daimonapp-native").unwrap())
}

#[test]
fn a_client_that_is_not_named_gets_the_least() {
    let c = other().capabilities();
    assert_eq!(c.text_limit, None);
    assert!(!c.edits && !c.buttons && !c.known_author);
    assert_eq!(c.place, Place::Unknown);
}

/// The two places of today, and neither for any other.
#[test]
fn an_answer_is_seen_where_its_client_shows_it() {
    let seen = |surface, conversation: &str| {
        let conversation = conversation.into();
        ReturnAddress {
            surface,
            conversation,
            message: None,
        }
        .shows("100:7")
    };
    assert!(seen(Surface::Telegram, "100:7") && !seen(Surface::Telegram, "100:1"));
    assert!(!seen(Surface::Web, "100:7") && seen(Surface::Web, "100:1"));
    for surface in [Surface::Matrix, Surface::Internal, other()] {
        assert!(!seen(surface, "100:7") && !seen(surface, "100:1"));
    }
}
