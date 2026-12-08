use embedded_graphics::{
    framebuffer::Framebuffer,
    pixelcolor::{
        Rgb565,
        raw::{LittleEndian, RawU16},
    },
};

type PanelBitmap = Framebuffer<Rgb565, RawU16, LittleEndian, 320, 170, { 320 * 170 * 2 }>;

/// What the LCD shows while video goes to the monitor. `detachable` adds the
/// key that hands the deck back to the desk.
pub(crate) fn hdmi_screen(host: &str, detachable: bool) -> PanelBitmap {
    let mut frame = PanelBitmap::new();
    let palette = ui::Palette::MINT;
    let mut canvas = ui::Canvas(&mut frame, palette);
    canvas.clear();
    let title = "Streaming on HDMI";
    canvas.text(
        (320 - ui::text_width(title, true)) / 2,
        78,
        title,
        palette.accent,
        true,
    );
    let host = ui::fit(host, 300, false);
    canvas.text(
        (320 - ui::body_width(&host)) / 2,
        104,
        &host,
        palette.muted,
        false,
    );
    if detachable {
        let hint = "Fn+Tab  Use the deck";
        canvas.text(
            (320 - ui::body_width(hint)) / 2,
            146,
            hint,
            palette.muted,
            false,
        );
    }
    frame
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn host_name_changes_only_the_secondary_line() {
        let a = hdmi_screen("A", true);
        let b = hdmi_screen("B", true);
        let title = 90 * 640;
        assert_eq!(&a.data()[..title], &b.data()[..title]);
        assert_ne!(&a.data()[title..], &b.data()[title..]);
        let hint = 140 * 640;
        assert_eq!(&a.data()[..hint], &hdmi_screen("A", false).data()[..hint]);
        assert_ne!(&a.data()[hint..], &hdmi_screen("A", false).data()[hint..]);
    }
}
