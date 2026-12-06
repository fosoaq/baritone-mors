// baritone-rs engine: Minecraft's improved Perlin noise and its octave sum, as the nether's terrain used them. Ported from upstream's
// `NoiseGeneratorImproved` and `NoiseGeneratorOctaves`. LGPL-3.0-or-later, see lib.rs.
use super::random::JavaRandom;

const GRAD_X: [f64; 16] = [1.0, -1.0, 1.0, -1.0, 1.0, -1.0, 1.0, -1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, -1.0, 0.0];
const GRAD_Y: [f64; 16] = [1.0, 1.0, -1.0, -1.0, 0.0, 0.0, 0.0, 0.0, 1.0, -1.0, 1.0, -1.0, 1.0, -1.0, 1.0, -1.0];
const GRAD_Z: [f64; 16] = [0.0, 0.0, 0.0, 0.0, 1.0, 1.0, -1.0, -1.0, 1.0, 1.0, -1.0, -1.0, 0.0, 1.0, 0.0, -1.0];

/// One layer of noise.
pub struct NoiseGeneratorImproved {
    permutations: [i16; 512],
    x_coord: f64,
    y_coord: f64,
    z_coord: f64,
}

fn lerp(a: f64, b: f64, c: f64) -> f64 {
    b + a * (c - b)
}

fn grad(hash: i32, x: f64, y: f64, z: f64) -> f64 {
    let i = (hash & 15) as usize;
    GRAD_X[i] * x + GRAD_Y[i] * y + GRAD_Z[i] * z
}

/// Java's `(int) d` then one less when that rounded up.
fn cell(d: f64) -> i32 {
    let i = d as i32;
    if d < f64::from(i) {
        i - 1
    } else {
        i
    }
}

fn fade(d: f64) -> f64 {
    d * d * d * (d * (d * 6.0 - 15.0) + 10.0)
}

impl NoiseGeneratorImproved {
    pub fn new(random: &mut JavaRandom) -> NoiseGeneratorImproved {
        let x_coord = random.next_double() * 256.0;
        let y_coord = random.next_double() * 256.0;
        let z_coord = random.next_double() * 256.0;
        let mut permutations = [0i16; 512];
        for (i, p) in permutations.iter_mut().take(256).enumerate() {
            *p = i as i16;
        }
        for l in 0..256usize {
            let j = random.next_int_bound(256 - l as i32) as usize + l;
            permutations.swap(l, j);
            permutations[l + 256] = permutations[l];
        }
        NoiseGeneratorImproved { permutations, x_coord, y_coord, z_coord }
    }

    /// Adds this layer's noise to `noise` for a box of `x_size * y_size * z_size` samples. `y_size` of one is the path the native library dropped.
    #[allow(clippy::too_many_arguments)]
    pub fn populate(&self, noise: &mut [f64], x_offset: f64, y_offset: f64, z_offset: f64, x_size: usize, y_size: usize, z_size: usize, x_scale: f64, y_scale: f64, z_scale: f64, noise_scale: f64) {
        assert!(y_size != 1, "ySize == 1 uses a code path the native library did not keep");
        let p = |i: i32| i32::from(self.permutations[i as usize]);
        let mut i = 0usize;
        let d0 = 1.0 / noise_scale;
        let mut k = -1;
        let (mut d1, mut d2, mut d3, mut d4) = (0.0, 0.0, 0.0, 0.0);
        for l2 in 0..x_size {
            let mut d5 = x_offset + l2 as f64 * x_scale + self.x_coord;
            let i3 = cell(d5);
            let j3 = i3 & 255;
            d5 -= f64::from(i3);
            let d6 = fade(d5);
            for k3 in 0..z_size {
                let mut d7 = z_offset + k3 as f64 * z_scale + self.z_coord;
                let l3 = cell(d7);
                let i4 = l3 & 255;
                d7 -= f64::from(l3);
                let d8 = fade(d7);
                for j4 in 0..y_size {
                    let mut d9 = y_offset + j4 as f64 * y_scale + self.y_coord;
                    let k4 = cell(d9);
                    let l4 = k4 & 255;
                    d9 -= f64::from(k4);
                    let d10 = fade(d9);
                    if j4 == 0 || l4 != k {
                        k = l4;
                        let l = p(j3) + l4;
                        let i1 = p(l) + i4;
                        let j1 = p(l + 1) + i4;
                        let k1 = p(j3 + 1) + l4;
                        let l1 = p(k1) + i4;
                        let i2 = p(k1 + 1) + i4;
                        d1 = lerp(d6, grad(p(i1), d5, d9, d7), grad(p(l1), d5 - 1.0, d9, d7));
                        d2 = lerp(d6, grad(p(j1), d5, d9 - 1.0, d7), grad(p(i2), d5 - 1.0, d9 - 1.0, d7));
                        d3 = lerp(d6, grad(p(i1 + 1), d5, d9, d7 - 1.0), grad(p(l1 + 1), d5 - 1.0, d9, d7 - 1.0));
                        d4 = lerp(d6, grad(p(j1 + 1), d5, d9 - 1.0, d7 - 1.0), grad(p(i2 + 1), d5 - 1.0, d9 - 1.0, d7 - 1.0));
                    }
                    let d11 = lerp(d10, d1, d2);
                    let d12 = lerp(d10, d3, d4);
                    let d13 = lerp(d8, d11, d12);
                    noise[i] += d13 * d0;
                    i += 1;
                }
            }
        }
    }
}

/// Several layers, each at half the scale of the one before.
pub struct NoiseGeneratorOctaves {
    generators: Vec<NoiseGeneratorImproved>,
}

fn lfloor(value: f64) -> i64 {
    let i = value as i64;
    if value < i as f64 {
        i - 1
    } else {
        i
    }
}

impl NoiseGeneratorOctaves {
    pub fn new(random: &mut JavaRandom, octaves: usize) -> NoiseGeneratorOctaves {
        NoiseGeneratorOctaves { generators: (0..octaves).map(|_| NoiseGeneratorImproved::new(random)).collect() }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn generate(&self, x_offset: i32, y_offset: i32, z_offset: i32, x_size: usize, y_size: usize, z_size: usize, x_scale: f64, y_scale: f64, z_scale: f64) -> Vec<f64> {
        let mut noise = vec![0.0; x_size * y_size * z_size];
        let mut d3 = 1.0;
        for g in &self.generators {
            let mut d0 = f64::from(x_offset) * d3 * x_scale;
            let d1 = f64::from(y_offset) * d3 * y_scale;
            let mut d2 = f64::from(z_offset) * d3 * z_scale;
            let mut k = lfloor(d0);
            let mut l = lfloor(d2);
            d0 -= k as f64;
            d2 -= l as f64;
            k %= 16777216;
            l %= 16777216;
            d0 += k as f64;
            d2 += l as f64;
            g.populate(&mut noise, d0, d1, d2, x_size, y_size, z_size, x_scale * d3, y_scale * d3, z_scale * d3, d3);
            d3 /= 2.0;
        }
        noise
    }
}
