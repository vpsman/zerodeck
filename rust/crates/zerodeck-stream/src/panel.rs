use embedded_graphics::{
    framebuffer::Framebuffer,
    pixelcolor::{
        Rgb565,
        raw::{LittleEndian, RawU16},
    },
};

type PanelBitmap = Framebuffer<Rgb565, RawU16, LittleEndian, 320, 170, { 320 * 170 * 2 }>;

pub(crate) fn hdmi_screen(host: &str) -> PanelBitmap {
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
    frame
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn host_name_changes_only_the_secondary_line() {
        let a = hdmi_screen("A");
        let b = hdmi_screen("B");
        let title = 90 * 640;
        assert_eq!(&a.data()[..title], &b.data()[..title]);
        assert_ne!(&a.data()[title..], &b.data()[title..]);
    }
}
