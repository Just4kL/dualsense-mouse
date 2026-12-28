//! Small dependency-free radix-2 FFT used by the spectral quality probe and
//! wavetable generation.

use std::f64::consts::PI;

/// In-place forward FFT (`X[k] = sum x[n] e^(-2*pi*i*k*n/N)`).
/// `re`/`im` must have the same power-of-two length.
pub(crate) fn fft_radix2(re: &mut [f64], im: &mut [f64]) {
    let n = re.len();
    debug_assert_eq!(n, im.len());
    debug_assert!(n.is_power_of_two());
    if n < 2 {
        return;
    }
    let mut j = 0_usize;
    for i in 0..n {
        if i < j {
            re.swap(i, j);
            im.swap(i, j);
        }
        let mut bit = n >> 1;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j ^= bit;
    }
    let mut length = 2_usize;
    while length <= n {
        let angle = -2.0 * PI / length as f64;
        let w_len_re = angle.cos();
        let w_len_im = angle.sin();
        let half = length / 2;
        for start in (0..n).step_by(length) {
            let mut w_re = 1.0_f64;
            let mut w_im = 0.0_f64;
            for offset in 0..half {
                let u = start + offset;
                let v = u + half;
                let t_re = re[v] * w_re - im[v] * w_im;
                let t_im = re[v] * w_im + im[v] * w_re;
                re[v] = re[u] - t_re;
                im[v] = im[u] - t_im;
                re[u] += t_re;
                im[u] += t_im;
                let next_re = w_re * w_len_re - w_im * w_len_im;
                w_im = w_re * w_len_im + w_im * w_len_re;
                w_re = next_re;
            }
        }
        length <<= 1;
    }
}

/// In-place inverse FFT (`x[n] = (1/N) sum X[k] e^(+2*pi*i*k*n/N)`).
pub(crate) fn ifft_radix2(re: &mut [f64], im: &mut [f64]) {
    debug_assert_eq!(re.len(), im.len());
    for value in im.iter_mut() {
        *value = -*value;
    }
    fft_radix2(re, im);
    let scale = 1.0 / re.len() as f64;
    for (r, i) in re.iter_mut().zip(im.iter_mut()) {
        *r *= scale;
        *i = -*i * scale;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forward_and_inverse_roundtrip() {
        let n = 64_usize;
        let original: Vec<f64> = (0..n)
            .map(|i| ((i * 7 + 3) as f64 * 0.37).sin() + 0.25 * (i as f64 * 1.1).cos())
            .collect();
        let mut re = original.clone();
        let mut im = vec![0.0_f64; n];
        fft_radix2(&mut re, &mut im);
        // A pure real input has a conjugate-symmetric spectrum.
        assert!((re[1] - re[n - 1]).abs() < 1e-12);
        assert!((im[1] + im[n - 1]).abs() < 1e-12);
        ifft_radix2(&mut re, &mut im);
        for (i, &expected) in original.iter().enumerate() {
            assert!((re[i] - expected).abs() < 1e-10, "frame {i}");
            assert!(im[i].abs() < 1e-10, "frame {i} imag");
        }
    }

    #[test]
    fn inverse_synthesizes_a_sine_from_its_spectrum() {
        let n = 32_usize;
        let amplitude = 0.75_f64;
        let harmonic = 3_usize;
        let mut re = vec![0.0_f64; n];
        let mut im = vec![0.0_f64; n];
        // X[h] = -j * N/2 * A, X[N-h] = +j * N/2 * A -> A * sin(2*pi*h*k/N).
        im[harmonic] = -(n as f64) / 2.0 * amplitude;
        im[n - harmonic] = (n as f64) / 2.0 * amplitude;
        ifft_radix2(&mut re, &mut im);
        for k in 0..n {
            let expected = amplitude * (2.0 * PI * harmonic as f64 * k as f64 / n as f64).sin();
            assert!((re[k] - expected).abs() < 1e-12, "frame {k}");
            assert!(im[k].abs() < 1e-12);
        }
    }
}
