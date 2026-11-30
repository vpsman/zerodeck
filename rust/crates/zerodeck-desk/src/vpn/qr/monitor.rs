use image::GrayImage;
use rustfft::{Fft, FftPlanner, num_complex::Complex32};
use std::sync::{Arc, OnceLock};

// A 700 x 500 crop of the half-resolution Bayer image retains the quiet zone
// around a centred code. Both FFT dimensions factor into small primes.
const W: usize = 420;
const H: usize = 300;
const TILE: usize = 12;
const RADII: [f32; 3] = [3.0, 3.3, 4.0];

unsafe extern "C" {
    fn vpn_zbar(data: *const u8, w: u32, h: u32, text: *mut u8, cap: usize) -> usize;
}

pub(super) fn read(img: &GrayImage) -> Option<String> {
    let mut text = [0; 4096];
    let n = unsafe {
        vpn_zbar(
            img.as_ptr(),
            img.width(),
            img.height(),
            text.as_mut_ptr(),
            text.len(),
        )
    };
    if n == 0 {
        return None;
    }
    std::str::from_utf8(&text[..n]).ok().map(str::to_owned)
}

struct Transform {
    rows: Arc<dyn Fft<f32>>,
    columns: Arc<dyn Fft<f32>>,
}

impl Transform {
    fn apply(&self, pixels: &mut [Complex32], transposed: &mut [Complex32]) {
        self.rows.process(pixels);
        for (y, row) in pixels.chunks_exact(W).enumerate() {
            for (x, &v) in row.iter().enumerate() {
                transposed[x * H + y] = v;
            }
        }
        self.columns.process(transposed);
        for (x, column) in transposed.chunks_exact(H).enumerate() {
            for (y, &v) in column.iter().enumerate() {
                pixels[y * W + x] = v;
            }
        }
    }
}

struct Filters {
    forward: Transform,
    inverse: Transform,
    gains: [Vec<f32>; 3],
}

impl Filters {
    fn new() -> Self {
        let mut planner = FftPlanner::new();
        let forward = Transform {
            rows: planner.plan_fft_forward(W),
            columns: planner.plan_fft_forward(H),
        };
        let inverse = Transform {
            rows: planner.plan_fft_inverse(W),
            columns: planner.plan_fft_inverse(H),
        };
        let mut tmp = vec![Complex32::default(); W * H];
        let gains = RADII.map(|radius| {
            // Wiener inverse of a soft-edged defocus disk. The regularizer
            // limits amplification at frequencies lost to lens blur.
            let mut disk = vec![Complex32::default(); W * H];
            let mut sum = 0.0;
            for y in -5i32..=5 {
                for x in -5i32..=5 {
                    let weight = (radius + 0.5 - ((x * x + y * y) as f32).sqrt()).clamp(0.0, 1.0);
                    disk[y.rem_euclid(H as i32) as usize * W + x.rem_euclid(W as i32) as usize]
                        .re = weight;
                    sum += weight;
                }
            }
            forward.apply(&mut disk, &mut tmp);
            disk.into_iter()
                .map(|v| {
                    let response = v.re / sum;
                    response / ((response * response + 0.009) * (W * H) as f32)
                })
                .collect()
        });
        Self {
            forward,
            inverse,
            gains,
        }
    }
}

fn lerp(a: f32, b: f32, f: f32) -> f32 {
    a + (b - a) * f
}

fn position(pos: f32, len: usize) -> (usize, usize, f32) {
    let pos = pos.clamp(0.0, (len - 1) as f32);
    let i = pos as usize;
    (i, (i + 1).min(len - 1), pos - i as f32)
}

pub(super) fn recover(half: &GrayImage, radius: usize) -> Option<String> {
    if half.dimensions() != (820, 616) {
        return None;
    }
    let mut pixels = vec![Complex32::default(); W * H];
    let mut levels = vec![(255.0_f32, 0.0_f32); W / TILE * (H / TILE)];
    for y in 0..H {
        let (top, bottom, fy) = position(58.0 + (y as f32 + 0.5) * 5.0 / 3.0 - 0.5, 616);
        for x in 0..W {
            let (left, right, fx) = position(60.0 + (x as f32 + 0.5) * 5.0 / 3.0 - 0.5, 820);
            let row = |j: usize| {
                lerp(
                    half.as_raw()[j * 820 + left] as f32,
                    half.as_raw()[j * 820 + right] as f32,
                    fx,
                )
            };
            let value = lerp(row(top), row(bottom), fy);
            pixels[y * W + x].re = value;
            let range = &mut levels[(y / TILE) * (W / TILE) + x / TILE];
            range.0 = range.0.min(value);
            range.1 = range.1.max(value);
        }
    }
    // Interpolate local black and white levels to compensate for shading.
    for y in 0..H {
        let (t, b, fy) = position((y as f32 + 0.5) / TILE as f32 - 0.5, H / TILE);
        for x in 0..W {
            let (l, r, fx) = position((x as f32 + 0.5) / TILE as f32 - 0.5, W / TILE);
            let range = |row| {
                let (a, b): (f32, f32) = levels[row * (W / TILE) + l];
                let (c, d): (f32, f32) = levels[row * (W / TILE) + r];
                (lerp(a, c, fx), lerp(b, d, fx))
            };
            let (a, c) = range(t);
            let (b, d) = range(b);
            let lo = lerp(a, b, fy);
            let pixel = &mut pixels[y * W + x].re;
            *pixel = (*pixel - lo) / (lerp(c, d, fy) - lo).max(18.0);
        }
    }
    static FILTERS: OnceLock<Filters> = OnceLock::new();
    let filters = FILTERS.get_or_init(Filters::new);
    let mut tmp = vec![Complex32::default(); W * H];
    filters.forward.apply(&mut pixels, &mut tmp);
    for (pixel, &gain) in pixels.iter_mut().zip(&filters.gains[radius]) {
        *pixel *= gain;
    }
    filters.inverse.apply(&mut pixels, &mut tmp);
    for threshold in [0.48, 0.42, 0.54] {
        let binary = GrayImage::from_fn(W as u32, H as u32, |x, y| {
            image::Luma([if pixels[y as usize * W + x as usize].re > threshold {
                255
            } else {
                0
            }])
        });
        if let Some(text) = read(&binary) {
            return Some(text);
        }
    }
    None
}

#[test]
fn recovers_a_defocused_code() {
    use image::imageops::{FilterType, replace, resize};
    let code = image::load_from_memory(include_bytes!("../../../tests/example-qr.png"))
        .unwrap()
        .into_luma8();
    let reference = read(&code).expect("readable fixture");
    let code = resize(&code, 308, 308, FilterType::Nearest);
    let mut half = GrayImage::from_pixel(820, 616, image::Luma([255]));
    replace(&mut half, &code, 256, 154);
    // Average over a defocus disk before sampling the monitor image.
    let mut blurred = half.clone();
    for y in 149..467 {
        for x in 251..569 {
            let mut total = 0_u32;
            let mut count = 0;
            for dy in -5_i32..=5 {
                for dx in -5_i32..=5 {
                    if dx * dx + dy * dy <= 25 {
                        total += u32::from(half.get_pixel((x + dx) as u32, (y + dy) as u32)[0]);
                        count += 1;
                    }
                }
            }
            blurred.put_pixel(x as u32, y as u32, image::Luma([(total / count) as u8]));
        }
    }
    assert!((0..RADII.len()).any(|r| recover(&blurred, r).as_ref() == Some(&reference)));
}
