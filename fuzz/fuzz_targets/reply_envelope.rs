#![no_main]

use libfuzzer_sys::fuzz_target;
use maktab_protocol::web::frame::{Envelope, EnvelopeHead, Reply};

// A reply header that decodes must encode back to a header that decodes the same.
fuzz_target!(|data: &[u8]| {
    let _ = EnvelopeHead::peek(data);
    if let Ok(envelope) = Envelope::<Reply>::decode(data) {
        let encoded = envelope.encode().expect("a decoded header fits the cap");
        let again = Envelope::<Reply>::decode(&encoded).expect("an encoded header decodes");
        assert_eq!(again, envelope);
    }
});
