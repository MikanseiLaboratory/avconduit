//! Feed arbitrary bytes to the container reader: header plus the payload slices it
//! hands out.

#![no_main]

use avconduit_relay::container;
use avconduit_relay::wire::FrameHeader;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    if let Ok(header) = FrameHeader::parse(data) {
        let _ = header.total_len();
        let _ = header.header_range();
        let _ = header.payload_range();
    }

    let _ = container::split_picture(data);
});
