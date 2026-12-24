//! Draws the Horon dawn: a sea of clouds seen from above, one dot per sample.
//!
//! `rustc --edition 2024 -O -D warnings sky.rs -o /tmp/sky && /tmp/sky > sky-dots.css`
//!
//! Every dot stores light, not colour: red is skylight, green is direct sun and
//! blue is air (distance haze). `sky.css` turns the three into colour and dot
//! size with one colour matrix per theme, so both themes share this drawing.
use std::fmt::Write;

/// Dots across one period, dots above and below the horizon, and the sun's column.
const COLS: usize = 320;
const SKY: i32 = 84;
const SEA: i32 = 90;
const SUN: f64 = 272.;
/// Focal length in dots, and the cloud tile's side in texels and world units.
const FOCAL: f64 = 178.;
const TILE: usize = 2048;
const SPAN: f64 = 12.;
/// Where the viewer floats over the tile: a deep valley ahead, lit heads to its right.
const SPOT: (f64, f64) = (384.2, 3.3);

fn hash(x: i32, y: i32, seed: i32) -> f64 {
    let mut a = (x as u32).wrapping_mul(0x9e37_79b1)
        ^ (y as u32).wrapping_mul(0x85eb_ca77)
        ^ (seed as u32).wrapping_mul(0xc2b2_ae3d);
    a = (a ^ (a >> 15)).wrapping_mul(0x2c1b_3c6d);
    a = (a ^ (a >> 12)).wrapping_mul(0x297a_2d39);
    f64::from(a ^ (a >> 15)) / f64::from(u32::MAX)
}

fn mix(a: f64, b: f64, t: f64) -> f64 {
    a + (b - a) * t
}

fn smooth(a: f64, b: f64, x: f64) -> f64 {
    let t = ((x - a) / (b - a)).clamp(0., 1.);
    t * t * (3. - 2. * t)
}

/// Value noise whose lattice wraps every `wrap` cells.
fn noise(x: f64, y: f64, wrap: (i32, i32), seed: i32) -> f64 {
    let (i, j) = (x.floor(), y.floor());
    let (u, v) = (smooth(0., 1., x - i), smooth(0., 1., y - j));
    let at = |di: i32, dj: i32| {
        hash(
            (i as i32 + di).rem_euclid(wrap.0),
            (j as i32 + dj).rem_euclid(wrap.1),
            seed,
        )
    };
    mix(mix(at(0, 0), at(1, 0), u), mix(at(0, 1), at(1, 1), u), v)
}

fn fbm(x: f64, y: f64, seed: i32) -> f64 {
    (0..5)
        .map(|o| 0.5_f64.powi(o + 1) * noise(x * 2_f64.powi(o), y * 2_f64.powi(o), (1 << 20, 1 << 20), seed + o))
        .sum()
}

/// Rounded cloud heads: the highest dome over a point, wrapping like `noise`.
fn domes(x: f64, y: f64, wrap: i32, seed: i32) -> f64 {
    let (i, j) = (x.floor() as i32, y.floor() as i32);
    let mut top = 0_f64;
    for a in i - 1..=i + 1 {
        for b in j - 1..=j + 1 {
            let cell = |k| hash(a.rem_euclid(wrap), b.rem_euclid(wrap), seed + k);
            let (dx, dy) = (x - f64::from(a) - cell(0), y - f64::from(b) - cell(1));
            let size = 0.62 + 0.38 * cell(2);
            top = top.max(size * (1. - (dx * dx + dy * dy) / (size * size)).max(0.).sqrt());
        }
    }
    top
}

struct Clouds(Vec<f32>);

impl Clouds {
    fn new() -> Self {
        let texel = |n: usize| {
            let (x, z) = ((n % TILE) as f64 / TILE as f64, (n / TILE) as f64 / TILE as f64);
            let sway = |f: f64, seed| noise(x * f, z * f, (f as i32, f as i32), seed) - 0.5;
            let (u, v) = (
                x + 0.030 * sway(11., 1) + 0.007 * sway(47., 2),
                z + 0.030 * sway(11., 3) + 0.007 * sway(47., 4),
            );
            let puff = |f: f64, seed| domes(u * f, v * f, f as i32, seed);
            let swell = noise(x * 5., z * 7., (5, 7), 5) * 0.6 + noise(x * 10., z * 14., (10, 14), 6) * 0.4;
            let body = 0.42 * puff(13., 10) + 0.26 * puff(29., 20) + 0.17 * puff(61., 30) + 0.10 * puff(127., 40);
            (0.66 * (swell - 0.5) + body * (0.45 + 0.75 * swell) - 0.40) as f32
        };
        let mut map = vec![0_f32; TILE * TILE];
        std::thread::scope(|s| {
            for (part, rows) in map.chunks_mut(TILE * 64).enumerate() {
                s.spawn(move || {
                    rows.iter_mut()
                        .enumerate()
                        .for_each(|(n, t)| *t = texel(part * TILE * 64 + n))
                });
            }
        });
        Self(map)
    }

    /// Height of the cloud tops over a world point.
    fn top(&self, x: f64, z: f64) -> f64 {
        let scale = TILE as f64 / SPAN;
        let (x, z) = (x * scale, z * scale);
        let (i, j) = (x.floor(), z.floor());
        let at = |a: f64, b: f64| f64::from(self.0[(b as i64 as usize % TILE) * TILE + a as i64 as usize % TILE]);
        mix(
            mix(at(i, j), at(i + 1., j), x - i),
            mix(at(i, j + 1.), at(i + 1., j + 1.), x - i),
            z - j,
        )
    }

    fn density(&self, x: f64, y: f64, z: f64) -> f64 {
        ((self.top(x, z) - y) * 16.).clamp(0., 1.)
    }

    /// Skylight, sunlight and haze along one view ray.
    fn trace(&self, col: f64, row: f64) -> [f64; 3] {
        let (dx, dy) = ((col - SUN) / FOCAL, -row / FOCAL);
        // The sun stands low over the horizon, ahead of the viewer.
        let (ly, lz) = (0.15, 0.989);
        let len = (dx * dx + dy * dy + 1.).sqrt();
        let phase = ((dy * ly + lz) / len).max(0.);
        let halo = 0.34 + 0.66 * phase.powi(6) + 0.70 * phase.powi(40);
        let (mut z, mut left, mut out) = ((1. - 0.44) / -dy, 1., [0.; 3]);
        while left > 0.02 && z < 90. {
            let step = 0.0075 * z;
            z += step;
            let (x, y) = (SPOT.0 + dx * z, 1. + dy * z);
            let ground = SPOT.1 + z;
            let d = self.density(x, y, ground);
            if d > 0. {
                let mut depth = 0.;
                let mut s = 0.035;
                while s < 1.7 {
                    depth += self.density(x, y + ly * s, ground + lz * s) * s * 0.42;
                    s *= 1.42;
                }
                let a = left * (1. - (-d * step * 26.).exp());
                let air = 1. - (-(z - 1.5).max(0.) / 15.).exp();
                let open = smooth(-0.40, 0.46, y) * (1. - 0.40 * d);
                out[0] += a * mix(0.04 + 1.15 * open, 0.50, air * 0.8);
                out[1] += a * ((-5.6 * depth).exp() * halo * (1. - 0.30 * air) + 0.42 * air * phase.powi(26));
                out[2] += a * air;
                left -= a;
            }
        }
        // Sunlit cloud gives up some of its blue, which keeps the rims golden.
        [
            (out[0] + left * 0.5) * (1. - 0.50 * out[1].min(1.)),
            out[1],
            out[2] + left,
        ]
    }
}

/// The rising sun, its glow, and high cloud on a ceiling that vanishes at the sun.
fn air(col: f64, row: f64) -> [f64; 3] {
    let (up, dx) = (-row, col - SUN);
    let fade = (1. - up / 38.).max(0.);
    let wide = (-(dx / 118.).powi(2)).exp();
    let glow = (-(dx / 50.).powi(2) - (up / 16.).powi(2)).exp();
    let bed = (-up / 7.).exp();
    let bar = smooth(0.50, 0.68, fbm(col * 0.028 + 9., up * 0.31 + col * 0.004, 60))
        * fade
        * (0.35 + 0.65 * wide)
        * smooth(0., 9., up);
    // Perspective: a point on the ceiling is as far as it is close to the horizon,
    // so long wind-combed cloud fans out from the sun.
    let (x, z) = (dx / (up + 9.), 90. / (up + 9.));
    let bend = fbm(x * 0.4 + 30., z * 0.5, 70) - 0.48;
    let veil = smooth(0.36, 0.62, fbm(x * 0.55 + 2.2 * bend + 53., z * 0.75 + 7., 80));
    let comb = smooth(0.30, 0.66, fbm(x * 4.2 + 7. * bend + 20., z * 0.55 + 3., 85));
    let high = veil * (0.25 + 0.75 * comb) * smooth(5., 26., up) * smooth(f64::from(SKY), 44., up);
    let near = (-(dx / 150.).powi(2) - (up / 60.).powi(2)).exp();
    let disc = smooth(10.4, 9.2, (dx * dx + (up - 1.5).powi(2)).sqrt());
    [
        mix(0.10 * bed + 0.20 * fade.powi(2) + 0.24 * bar + 0.46 * high, 0.34, disc),
        (0.50 * bed * (0.40 + 0.60 * wide) + 0.62 * glow + 0.42 * bar * wide + 0.50 * high * near).max(disc),
        mix(fade * (0.55 + 0.45 * bed), 0., disc),
    ]
}

fn main() {
    let clouds = Clouds::new();
    let rows: Vec<i32> = (-SKY..SEA).collect();
    let mut dots = vec![[0_f64; 3]; rows.len() * COLS];
    std::thread::scope(|s| {
        for (line, &row) in dots.chunks_mut(COLS).zip(&rows) {
            let clouds = &clouds;
            s.spawn(move || {
                let light = |col: f64| {
                    let mut sum = [0.; 3];
                    for n in 0..16 {
                        let (u, v) = (f64::from(n % 4) * 0.25 + 0.125, f64::from(n / 4) * 0.25 + 0.125);
                        let (x, y) = (col + u - 0.5, f64::from(row) + v);
                        let one = if row < 0 { air(x, y) } else { clouds.trace(x, y) };
                        (0..3).for_each(|c| sum[c] += one[c] / 16.);
                    }
                    sum
                };
                for (col, dot) in line.iter_mut().enumerate() {
                    *dot = light(col as f64);
                    // Fold the overhang back in, so the drawing repeats without a seam.
                    let seam = 36.;
                    if (col as f64) < seam {
                        let past = light((col + COLS) as f64);
                        let t = smooth(0., seam, col as f64);
                        (0..3).for_each(|c| dot[c] = mix(past[c], dot[c], t));
                    }
                }
            });
        }
    });
    let (mut image, mut place, mut drift) = (String::new(), String::new(), String::new());
    for (line, row) in dots.chunks(COLS).zip(&rows) {
        // High air is soft, so fewer stops carry it.
        let skip = match *row {
            ..-24 => 4,
            -24..-13 => 2,
            _ => 1,
        };
        let mut stops = String::new();
        for col in (0..=COLS).step_by(skip) {
            stops.push_str(",#");
            for (c, v) in line[col % COLS].iter().enumerate() {
                let grain = hash((col % COLS) as i32, *row, 90 + c as i32) - 0.5;
                write!(stops, "{:x}", (v * 15. + grain * 0.7).round().clamp(0., 15.) as u32).unwrap();
            }
        }
        let near = if *row < 0 { 1.5 } else { 1.5 + 0.3 * f64::from(*row) };
        write!(image, ",\nlinear-gradient(90deg{stops})").unwrap();
        write!(place, ",85% calc(var(--hr-y) + {row}em)").unwrap();
        write!(drift, ",calc(85% + {near:.1}em) calc(var(--hr-y) + {row}em)").unwrap();
    }
    let host = ".tv-grid:has(.sf-main[data-app='horon'] .sf-slot.open) >";
    println!("/* Generated by sky.rs: one gradient per row of dots, no image file. */");
    println!(
        "{host} :is(.tv-pbars, .tv-rows)::before {{\nbackground-image: {};",
        &image[2..]
    );
    println!("background-position: {};\n}}", &place[1..]);
    println!(
        "@keyframes horon-drift {{ to {{ background-position: {}; }} }}",
        &drift[1..]
    );
    println!("{host} .tv-rows::after {{ box-shadow: {}; }}", stars(0));
    println!("{host} .tv-blocks::before {{ box-shadow: {}; }}", stars(1));
}

/// Stars as shadows of one dot at the wordmark's centre, so the space around the
/// name and the hint stays clear in every pane. Half the stars twinkle apart.
fn stars(half: i32) -> String {
    let mut out = String::new();
    for n in 0..2000 {
        let pick = |k| hash(n, half, 200 + k);
        let (x, y) = (pick(0) * 312. - 156., pick(1) * 140. - 76.);
        // A tilted river of small stars, brighter knots inside it.
        let river = (-((y + 0.30 * x + 12. + 18. * (fbm(x * 0.03 + 40., 3., 210) - 0.5)) / 13.).powi(2)).exp();
        let low = smooth(64., 14., y);
        if (x / 46.).powi(2) + ((y - 5.) / 17.).powi(2) < 1. || pick(2) > (0.07 + 0.55 * river) * low {
            continue;
        }
        let size = pick(3).powi(7);
        let alpha = (0.30 + 0.70 * size + 0.25 * river * pick(4)).min(1.) * low;
        let tint = ["fff", "cdf", "fdb", "bcf"][(pick(5) * 4.) as usize];
        write!(
            out,
            ",{x:.0}em {y:.0}em 0 {:.2}em #{tint}{:x}",
            size * 0.24 - 0.02,
            (alpha * 15.) as u32
        )
        .unwrap();
    }
    out[1..].to_string()
}
