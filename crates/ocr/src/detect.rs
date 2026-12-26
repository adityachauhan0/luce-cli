//! From the detector's probability map to line boxes. Pure.
//!
//! The model marks a shrunken core of each line. Each connected core becomes a rotated rectangle,
//! which is then grown back out, as PaddleOCR's `DBPostProcess` does.

/// Pixels at or above this probability are text.
const THRESHOLD: f32 = 0.3;
/// A region's mean probability must reach this.
const BOX_THRESHOLD: f32 = 0.6;
/// How far a region grows back: its area over its perimeter, times this.
const UNCLIP: f32 = 1.5;
/// Regions with a shorter side than this are noise.
const SMALLEST: f32 = 3.;
const MOST_REGIONS: usize = 2000;
/// A line this long for its height says which way the page leans.
const LONG_LINE: f32 = 5.;
/// The most a line may lean from its page.
const MOST_LEAN: f32 = 0.26;

/// A rotated rectangle: its middle, the unit vector along it, and its size along and across.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LineBox {
    pub cx: f32,
    pub cy: f32,
    pub ux: f32,
    pub uy: f32,
    pub width: f32,
    pub height: f32,
}

impl LineBox {
    /// A point `along` from the left end, and `across` from the middle, in image space.
    pub fn at(&self, along: f32, across: f32) -> (f32, f32) {
        let along = along - self.width / 2.;
        (
            self.cx + self.ux * along - self.uy * across,
            self.cy + self.uy * along + self.ux * across,
        )
    }

    pub fn scaled(&self, x: f32, y: f32) -> LineBox {
        LineBox {
            cx: self.cx * x,
            cy: self.cy * y,
            width: self.width * x,
            height: self.height * y,
            ..*self
        }
    }
}

/// The convex hull of points, by the monotone chain.
fn hull(mut points: Vec<(f32, f32)>) -> Vec<(f32, f32)> {
    points.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.total_cmp(&b.1)));
    points.dedup();
    if points.len() < 3 {
        return points;
    }
    let turn = |o: (f32, f32), a: (f32, f32), b: (f32, f32)| {
        (a.0 - o.0) * (b.1 - o.1) - (a.1 - o.1) * (b.0 - o.0)
    };
    let mut chain: Vec<(f32, f32)> = Vec::with_capacity(points.len() * 2);
    for &point in &points {
        while chain.len() >= 2 && turn(chain[chain.len() - 2], chain[chain.len() - 1], point) <= 0.
        {
            chain.pop();
        }
        chain.push(point);
    }
    let floor = chain.len() + 1;
    for &point in points.iter().rev().skip(1) {
        while chain.len() >= floor
            && turn(chain[chain.len() - 2], chain[chain.len() - 1], point) <= 0.
        {
            chain.pop();
        }
        chain.push(point);
    }
    chain.pop();
    chain
}

/// The box along a direction that holds all the points.
fn box_along(points: &[(f32, f32)], ux: f32, uy: f32) -> LineBox {
    let (mut low_u, mut high_u, mut low_v, mut high_v) = (f32::MAX, f32::MIN, f32::MAX, f32::MIN);
    for &(x, y) in points {
        let (u, v) = (x * ux + y * uy, -x * uy + y * ux);
        low_u = low_u.min(u);
        high_u = high_u.max(u);
        low_v = low_v.min(v);
        high_v = high_v.max(v);
    }
    let (mid_u, mid_v) = ((low_u + high_u) / 2., (low_v + high_v) / 2.);
    LineBox {
        cx: mid_u * ux - mid_v * uy,
        cy: mid_u * uy + mid_v * ux,
        ux,
        uy,
        width: high_u - low_u,
        height: high_v - low_v,
    }
}

/// The smallest rectangle around a hull, with its long side running left to right.
fn smallest_box(hull: &[(f32, f32)]) -> LineBox {
    let mut best = box_along(hull, 1., 0.);
    for (index, &from) in hull.iter().enumerate() {
        let to = hull[(index + 1) % hull.len()];
        let (dx, dy) = (to.0 - from.0, to.1 - from.1);
        let length = dx.hypot(dy);
        if length < 0.5 {
            continue;
        }
        let found = box_along(hull, dx / length, dy / length);
        if found.width * found.height < best.width * best.height {
            best = found;
        }
    }
    // Turn it so it reads left to right along its long side.
    if best.height > best.width {
        best = LineBox {
            ux: -best.uy,
            uy: best.ux,
            width: best.height,
            height: best.width,
            ..best
        };
    }
    if best.ux < 0. {
        best.ux = -best.ux;
        best.uy = -best.uy;
    }
    best
}

/// Connected text regions: the edge pixels of each, and its mean probability.
fn regions(map: &[f32], width: usize, height: usize) -> Vec<(Vec<(f32, f32)>, f32)> {
    let mut seen = vec![false; map.len()];
    let mut found = Vec::new();
    let mut stack = Vec::new();
    let on = |index: usize| map[index] >= THRESHOLD;
    for start in 0..map.len() {
        if seen[start] || !on(start) {
            continue;
        }
        seen[start] = true;
        stack.push(start);
        let mut edge = Vec::new();
        let (mut sum, mut count) = (0_f32, 0_usize);
        while let Some(index) = stack.pop() {
            let (x, y) = (index % width, index / width);
            sum += map[index];
            count += 1;
            let mut outer = x == 0 || y == 0 || x + 1 == width || y + 1 == height;
            let mut visit = |next: usize, stack: &mut Vec<usize>| {
                if on(next) {
                    if !seen[next] {
                        seen[next] = true;
                        stack.push(next);
                    }
                } else {
                    outer = true;
                }
            };
            if x > 0 {
                visit(index - 1, &mut stack);
            }
            if x + 1 < width {
                visit(index + 1, &mut stack);
            }
            if y > 0 {
                visit(index - width, &mut stack);
            }
            if y + 1 < height {
                visit(index + width, &mut stack);
            }
            if outer {
                // A pixel covers a square, so the box should reach its far side too.
                edge.push((x as f32, y as f32));
                edge.push((x as f32 + 1., y as f32 + 1.));
            }
        }
        found.push((edge, sum / count as f32));
    }
    found
}

/// Grows a box back out over the margin the model shrank it by.
fn unclip(found: &LineBox) -> LineBox {
    let area = found.width * found.height;
    let perimeter = 2. * (found.width + found.height);
    let grow = area * UNCLIP / perimeter;
    LineBox {
        width: found.width + 2. * grow,
        height: found.height + 2. * grow,
        ..*found
    }
}

/// The line boxes in a probability map of `width` by `height`.
pub fn boxes(map: &[f32], width: usize, height: usize) -> Vec<LineBox> {
    let mut parts: Vec<(Vec<(f32, f32)>, LineBox)> = regions(map, width, height)
        .into_iter()
        .filter(|(_, score)| *score >= BOX_THRESHOLD)
        .map(|(edge, _)| {
            let outline = hull(edge);
            let found = smallest_box(&outline);
            (outline, found)
        })
        .filter(|(_, found)| found.height >= SMALLEST && found.width >= SMALLEST)
        .collect();
    parts.sort_by(|a, b| (b.1.width * b.1.height).total_cmp(&(a.1.width * a.1.height)));
    parts.truncate(MOST_REGIONS);

    // Long lines say how the page leans. Short ones can't: a box around "o" could point anywhere.
    let mut leans: Vec<f32> = parts
        .iter()
        .filter(|(_, found)| found.width >= found.height * LONG_LINE)
        .map(|(_, found)| found.uy.atan2(found.ux))
        .collect();
    leans.sort_by(f32::total_cmp);
    let lean = leans.get(leans.len() / 2).copied().unwrap_or(0.);
    let (lean_x, lean_y) = (lean.cos(), lean.sin());
    parts
        .into_iter()
        .map(|(outline, found)| {
            let own = found.uy.atan2(found.ux);
            let long = found.width >= found.height * LONG_LINE;
            if long && (own - lean).abs() <= MOST_LEAN {
                found
            } else {
                box_along(&outline, lean_x, lean_y)
            }
        })
        .map(|found| unclip(&found))
        .collect()
}

/// How tall a box may be against the distance to the next line. Growing back out is a guess, and
/// on tightly set text it runs into the lines above and below, which the recogniser then reads.
const MOST_LEADING: f32 = 1.12;

/// Holds each box to the room between its neighbours above and below.
pub fn trim_to_neighbours(lines: Vec<LineBox>) -> Vec<LineBox> {
    let span = |line: &LineBox| (line.cx - line.width / 2., line.cx + line.width / 2.);
    lines
        .iter()
        .map(|line| {
            let (left, right) = span(line);
            let nearest = lines
                .iter()
                .filter(|other| {
                    let (a, b) = span(other);
                    b.min(right) - a.max(left) > 0.3 * (b - a).min(right - left)
                })
                .map(|other| (other.cy - line.cy).abs())
                .filter(|gap| *gap > line.height * 0.3)
                .fold(f32::MAX, f32::min);
            LineBox {
                height: line.height.min(nearest * MOST_LEADING),
                ..*line
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn map_with(rects: &[(usize, usize, usize, usize)], width: usize, height: usize) -> Vec<f32> {
        let mut map = vec![0.; width * height];
        for &(x0, y0, x1, y1) in rects {
            for y in y0..y1 {
                map[y * width + x0..y * width + x1].fill(0.9);
            }
        }
        map
    }

    #[test]
    fn a_core_becomes_a_box_grown_back_out() {
        let map = map_with(&[(20, 30, 120, 40)], 200, 100);
        let found = boxes(&map, 200, 100);
        assert_eq!(found.len(), 1);
        let line = found[0];
        assert!((line.cx - 70.).abs() < 1.5 && (line.cy - 35.).abs() < 1.5);
        assert!(line.width > 100. && line.height > 10.);
        assert!(line.ux > 0.99);
    }

    #[test]
    fn faint_regions_are_dropped() {
        let mut map = map_with(&[(20, 30, 120, 40)], 200, 100);
        map.iter_mut().for_each(|value| *value *= 0.5);
        assert!(boxes(&map, 200, 100).is_empty());
    }

    #[test]
    fn specks_are_dropped() {
        let map = map_with(&[(20, 30, 22, 32)], 200, 100);
        assert!(boxes(&map, 200, 100).is_empty());
    }

    #[test]
    fn a_leaning_line_keeps_its_lean_and_short_ones_follow_it() {
        let (width, height) = (400, 200);
        let mut map = vec![0.; width * height];
        for x in 20..320 {
            let y = 50 + x / 20;
            for row in y..y + 8 {
                map[row * width + x] = 0.9;
            }
        }
        for y in 120..128 {
            map[y * width + 40..y * width + 48].fill(0.9);
        }
        let found = boxes(&map, width, height);
        assert_eq!(found.len(), 2);
        for line in &found {
            assert!((line.uy / line.ux - 0.05).abs() < 0.02, "{line:?}");
        }
    }

    #[test]
    fn a_box_stays_out_of_the_lines_around_it() {
        let line = |cy, cx| LineBox {
            cx,
            cy,
            ux: 1.,
            uy: 0.,
            width: 100.,
            height: 30.,
        };
        let trimmed =
            trim_to_neighbours(vec![line(100., 100.), line(120., 100.), line(120., 600.)]);
        assert!((trimmed[0].height - 22.4).abs() < 0.01);
        assert_eq!(trimmed[2].height, 30., "a line alone keeps its height");
    }

    #[test]
    fn points_along_a_box_run_left_to_right() {
        let line = LineBox {
            cx: 50.,
            cy: 10.,
            ux: 1.,
            uy: 0.,
            width: 100.,
            height: 20.,
        };
        assert_eq!(line.at(0., -10.), (0., 0.));
        assert_eq!(line.at(100., 10.), (100., 20.));
    }
}
