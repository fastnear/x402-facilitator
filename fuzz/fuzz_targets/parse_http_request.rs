#![no_main]

use libfuzzer_sys::fuzz_target;
use x402_near_facilitator::near_intents::request;
use x402_near_facilitator::{config::PaymentIdentifierConfig, protocol::parse_request};

fuzz_target!(|data: &[u8]| {
    // accept_v1 = true exercises the legacy v1 sniff + translation branch as
    // well; v2-shaped inputs take the same path either way.
    let _ = parse_request(data, &PaymentIdentifierConfig::default(), true);
    if let Ok(parsed) = parse_request(data, &PaymentIdentifierConfig::default(), false) {
        // The near-intents structure check reads the canonical value the
        // boundary accepted, whichever route the boundary chose for it.
        let _ = request::parse(&parsed.value);
    }
});
