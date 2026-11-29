//! Feed arbitrary bytes to the video extension header parser.

#![no_main]

use avconduit_relay::wire::PictureHeader;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let _ = PictureHeader::parse(data);
});
