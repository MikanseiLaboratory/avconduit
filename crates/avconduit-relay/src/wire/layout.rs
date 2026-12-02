//! Picture layouts selected by the extension header's tag.
//!
//! The tag decides the sampling, whether an alpha plane is present and how many
//! blocks a macroblock holds. See `docs/protocol/video.md` §2.2.
//!
//! The intra picture codec lives in the separate `shq` crate and names the same
//! layouts, so this module re-exports its types instead of keeping a second copy:
//! the relay's wire parser and the codec cannot disagree about a FourCC. The wire
//! framing itself — the extension header, the container and the field position —
//! stays here.

pub use shq::{Layout, Sampling};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tags_round_trip() {
        for layout in [
            Layout::Shq0,
            Layout::Shq2,
            Layout::Shq4,
            Layout::Shq7,
            Layout::Shq9,
            Layout::H264,
            Layout::Hevc,
            Layout::Av01,
            Layout::Regions,
        ] {
            assert_eq!(Layout::from_tag(&layout.tag()), Some(layout));
        }
    }

    #[test]
    fn sampling_matches_the_documented_table() {
        assert_eq!(Layout::Shq0.sampling(), Some(Sampling::Yuv420));
        assert_eq!(Layout::Shq2.sampling(), Some(Sampling::Yuv422));
        assert_eq!(Layout::Shq7.sampling(), Some(Sampling::Yuv422));
        assert_eq!(Layout::Shq4.sampling(), Some(Sampling::Yuv444));
        assert_eq!(Layout::Shq9.sampling(), Some(Sampling::Yuv444));
        assert_eq!(Layout::H264.sampling(), None);
    }

    #[test]
    fn alpha_only_on_the_keyed_layouts() {
        assert!(!Layout::Shq2.has_alpha());
        assert!(Layout::Shq7.has_alpha());
        assert!(Layout::Shq9.has_alpha());
        assert!(!Layout::H264.has_alpha());
    }

    #[test]
    fn block_counts_match_the_documented_table() {
        assert_eq!(Layout::Shq0.blocks_per_macroblock(), Some(6));
        assert_eq!(Layout::Shq2.blocks_per_macroblock(), Some(8));
        assert_eq!(Layout::Shq4.blocks_per_macroblock(), Some(12));
        assert_eq!(Layout::Shq7.blocks_per_macroblock(), Some(12));
        assert_eq!(Layout::Shq9.blocks_per_macroblock(), Some(16));
    }

    #[test]
    fn plane_sizes_follow_the_sampling() {
        let dims = Layout::Shq2.plane_dims(1920, 1080).expect("4:2:2");

        assert_eq!(dims[0], (1920, 1080));
        assert_eq!(dims[1], (960, 1080));
        assert_eq!(dims[3], (0, 0));

        let dims = Layout::Shq0.plane_dims(1920, 1080).expect("4:2:0");

        assert_eq!(dims[1], (960, 540));

        let dims = Layout::Shq7.plane_dims(1280, 720).expect("keyed");

        assert_eq!(dims[2], (640, 720));
        assert_eq!(dims[3], (1280, 720));
    }

    #[test]
    fn unknown_tags_are_rejected() {
        assert_eq!(Layout::from_tag(b"XXXX"), None);
    }
}
