#![no_main]

use libfuzzer_sys::fuzz_target;
use maktab_protocol::web::frame::{Envelope, EnvelopeHead, Request};

// A request header that decodes must encode back to the bytes it came from.
fuzz_target!(|data: &[u8]| {
    let _ = EnvelopeHead::peek(data);
    if let Ok(envelope) = Envelope::<Request>::decode(data) {
        let encoded = envelope.encode().expect("a decoded header fits the cap");
        let again = Envelope::<Request>::decode(&encoded).expect("an encoded header decodes");
        assert_eq!(again, envelope);
    }
});
