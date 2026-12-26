//! From a line's picture to its text. The sampling and the decoding are pure.

use crate::detect::LineBox;

/// The height the recogniser reads at.
pub const HEIGHT: usize = 48;
/// The narrowest strip worth feeding it.
const LEAST_WIDTH: usize = 16;
/// The widest it's given, at about 60 characters to the line per thousand.
const MOST_WIDTH: usize = 3200;

/// How wide a line's strip is at the reading height.
pub fn strip_width(line: &LineBox) -> usize {
    let ratio = line.width / line.height.max(1.);
    ((HEIGHT as f32 * ratio).ceil() as usize).clamp(LEAST_WIDTH, MOST_WIDTH)
}

/// Writes a line's strip into a padded batch row, planes of blue, green and red, scaled to -1..1,
/// sampling along the line's own slope.
pub fn sample_strip(
    rgb: &[u8],
    image_width: usize,
    image_height: usize,
    line: &LineBox,
    strip: usize,
    row_width: usize,
    out: &mut [f32],
) {
    let plane = HEIGHT * row_width;
    let step_u = line.width / strip as f32;
    let step_v = line.height / HEIGHT as f32;
    let pixel = |x: isize, y: isize, channel: usize| -> f32 {
        let x = x.clamp(0, image_width as isize - 1) as usize;
        let y = y.clamp(0, image_height as isize - 1) as usize;
        f32::from(rgb[(y * image_width + x) * 3 + channel])
    };
    for row in 0..HEIGHT {
        let across = (row as f32 + 0.5) * step_v - line.height / 2.;
        for column in 0..strip {
            let (x, y) = line.at((column as f32 + 0.5) * step_u, across);
            let (x, y) = (x - 0.5, y - 0.5);
            let (left, top) = (x.floor(), y.floor());
            let (fx, fy) = (x - left, y - top);
            let (left, top) = (left as isize, top as isize);
            for (plane_index, channel) in [2_usize, 1, 0].into_iter().enumerate() {
                let upper =
                    pixel(left, top, channel) * (1. - fx) + pixel(left + 1, top, channel) * fx;
                let lower = pixel(left, top + 1, channel) * (1. - fx)
                    + pixel(left + 1, top + 1, channel) * fx;
                let value = upper * (1. - fy) + lower * fy;
                out[plane_index * plane + row * row_width + column] = value / 127.5 - 1.;
            }
        }
    }
}

/// Greedy CTC decoding of one line: the likeliest class at each step, repeats and blanks gone.
/// Gives the text and its mean confidence.
pub fn decode(steps: &[f32], classes: usize, dictionary: &[String]) -> (String, f32) {
    let mut text = String::new();
    let mut previous = 0;
    let (mut sum, mut count) = (0., 0);
    for step in steps.chunks_exact(classes) {
        let (best, score) = step
            .iter()
            .enumerate()
            .fold((0, f32::MIN), |best, (index, value)| {
                if *value > best.1 {
                    (index, *value)
                } else {
                    best
                }
            });
        if best != 0 && best != previous {
            // Class 0 is the blank, and the class after the dictionary is a space.
            match dictionary.get(best - 1) {
                Some(found) => text.push_str(found),
                None => text.push(' '),
            }
            sum += score;
            count += 1;
        }
        previous = best;
    }
    (text, if count == 0 { 0. } else { sum / count as f32 })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn step(best: usize, classes: usize) -> Vec<f32> {
        let mut values = vec![0.; classes];
        values[best] = 0.9;
        values
    }

    #[test]
    fn repeats_fold_and_blanks_separate() {
        let dictionary: Vec<String> = ["a", "b"].map(str::to_owned).to_vec();
        let steps: Vec<f32> = [1, 1, 0, 1, 2, 2, 0, 3, 2]
            .iter()
            .flat_map(|best| step(*best, 4))
            .collect();
        let (text, confidence) = decode(&steps, 4, &dictionary);
        assert_eq!(text, "aab b");
        assert!((confidence - 0.9).abs() < 0.001);
    }

    #[test]
    fn nothing_read_is_empty_with_no_confidence() {
        let steps: Vec<f32> = [0, 0].iter().flat_map(|best| step(*best, 3)).collect();
        assert_eq!(decode(&steps, 3, &["a".to_owned()]), (String::new(), 0.));
    }

    #[test]
    fn a_strip_keeps_a_line_s_shape() {
        let line = LineBox {
            cx: 100.,
            cy: 12.,
            ux: 1.,
            uy: 0.,
            width: 200.,
            height: 24.,
        };
        assert_eq!(strip_width(&line), 400);
    }

    #[test]
    fn sampling_reads_blue_first_and_scales() {
        // A solid image of red 255, green 0, blue 0.
        let rgb = [255_u8, 0, 0].repeat(64 * 64);
        let line = LineBox {
            cx: 32.,
            cy: 32.,
            ux: 1.,
            uy: 0.,
            width: 32.,
            height: 16.,
        };
        let strip = 16;
        let mut out = vec![0.; 3 * HEIGHT * strip];
        sample_strip(&rgb, 64, 64, &line, strip, strip, &mut out);
        assert!((out[0] + 1.).abs() < 0.01, "blue plane first");
        assert!(
            (out[2 * HEIGHT * strip] - 1.).abs() < 0.01,
            "red plane last"
        );
    }
}
