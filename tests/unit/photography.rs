use super::{Settings, ShotClock, decode_bgra, srgb};

#[test]
fn display_output_never_inherits_hdr_filter() {
    let mut s = Settings::default();
    assert!(s.use_hdr_denoise());
    s.enhanced = true;
    assert!(!s.use_hdr_denoise());
    s.enhanced = false;
    assert!(s.use_hdr_denoise());
    s.denoise = false;
    assert!(!s.use_hdr_denoise());
}

#[test]
fn enhanced_roundtrip() {
    let mut data = Vec::new();
    for i in 0u8..=255 {
        data.extend([i, 0, 255 - i, 255]);
    }
    let rgb = decode_bgra(&data);
    for (i, p) in rgb.as_chunks::<3>().0.iter().enumerate() {
        assert_eq!(
            [srgb(p[0]), srgb(p[1]), srgb(p[2])],
            [255 - i as u8, 0, i as u8]
        );
    }
}

#[test]
fn shot_clock_excludes_pause() {
    let mut c = ShotClock::default();
    let t = std::time::Instant::now();
    let at = |ms| t + std::time::Duration::from_millis(ms);
    c.update(t, false);
    c.update(at(200), true);
    c.update(at(3000), true);
    c.update(at(4000), false);
    c.update(at(4800), false);
    assert_eq!(c.ms, 1000);
}
