//! Lines, blocks, shades and Powerline separators, drawn to the edges of the cell
//! so that they join at every size. The result is a coverage mask of one cell.

/// Whether `draw` knows the character: U+2500 to U+259F and U+E0B0 to U+E0B3.
pub(crate) fn covers(c: char) -> bool {
    matches!(c, '\u{2500}'..='\u{259f}' | '\u{e0b0}'..='\u{e0b3}')
}

const LIGHT: u16 = 1;
const HEAVY: u16 = 2;
const DOUBLE: u16 = 3;

/// Weights of the left, right, upper and lower arm of U+2500 to U+257F, one digit
/// each. 0 stands for dashes, arcs and diagonals, which are drawn separately.
#[rustfmt::skip]
const ARMS: [u16; 128] = [
    0x1100, 0x2200, 0x0011, 0x0022, 0, 0, 0, 0, 0, 0, 0, 0, 0x0101, 0x0201, 0x0102, 0x0202,
    0x1001, 0x2001, 0x1002, 0x2002, 0x0110, 0x0210, 0x0120, 0x0220,
    0x1010, 0x2010, 0x1020, 0x2020, 0x0111, 0x0211, 0x0121, 0x0112,
    0x0122, 0x0221, 0x0212, 0x0222, 0x1011, 0x2011, 0x1021, 0x1012,
    0x1022, 0x2021, 0x2012, 0x2022, 0x1101, 0x2101, 0x1201, 0x2201,
    0x1102, 0x2102, 0x1202, 0x2202, 0x1110, 0x2110, 0x1210, 0x2210,
    0x1120, 0x2120, 0x1220, 0x2220, 0x1111, 0x2111, 0x1211, 0x2211,
    0x1121, 0x1112, 0x1122, 0x2121, 0x1221, 0x2112, 0x1212, 0x2221,
    0x2212, 0x2122, 0x1222, 0x2222, 0, 0, 0, 0,
    0x3300, 0x0033, 0x0301, 0x0103, 0x0303, 0x3001, 0x1003, 0x3003,
    0x0310, 0x0130, 0x0330, 0x3010, 0x1030, 0x3030, 0x0311, 0x0133,
    0x0333, 0x3011, 0x1033, 0x3033, 0x3301, 0x1103, 0x3303, 0x3310,
    0x1130, 0x3330, 0x3311, 0x1133, 0x3333, 0, 0, 0,
    0, 0, 0, 0, 0x1000, 0x0010, 0x0100, 0x0001,
    0x2000, 0x0020, 0x0200, 0x0002, 0x1200, 0x0012, 0x2100, 0x0021,
];

/// Coverage of a cell of `width` × `height` pixels, row by row. `thickness` is that
/// of a light line.
pub(crate) fn draw(c: char, width: usize, height: usize, thickness: usize) -> Vec<u8> {
    let mut mask = Mask {
        width,
        height,
        data: vec![0; width * height],
    };
    let code = c as u32;
    match code {
        0x2504..=0x250b | 0x254c..=0x254f => dashes(&mut mask, code, thickness),
        0x256d..=0x2570 => arc(&mut mask, code, thickness),
        0x2571..=0x2573 => {
            if code != 0x2572 {
                mask.line((width, 0), (0, height), thickness);
            }
            if code != 0x2571 {
                mask.line((0, 0), (width, height), thickness);
            }
        }
        0x2500..=0x257f => lines(&mut mask, ARMS[code as usize - 0x2500], thickness),
        0x2580..=0x259f => block(&mut mask, code),
        _ => powerline(&mut mask, code, thickness),
    }
    mask.data
}

/// Coverage of a wave that is `width` pixels long and `height` high, including the
/// line itself. It continues in the next cell.
pub(crate) fn wave(width: usize, height: usize, thickness: usize) -> Vec<u8> {
    let mut mask = Mask {
        width,
        height,
        data: vec![0; width * height],
    };
    let (length, half) = (width as f32, height as f32 / 2.0);
    let line = thickness as f32 / 2.0;
    let swing = half - line;
    // Two parabolas instead of a sine: the same on every platform.
    mask.shape(|x, y| {
        let turn = 2.0 * x / length;
        let (part, sign) = if turn < 1.0 {
            (turn, -1.0)
        } else {
            (turn - 1.0, 1.0)
        };
        let bend = 4.0 * part * (1.0 - part);
        // Steep parts need more height for the same thickness.
        let slope = swing * 8.0 * (1.0 - 2.0 * part) / length;
        let reach = line * (1.0 + slope * slope).sqrt();
        (y - half - sign * swing * bend).abs() <= reach
    });
    mask.data
}

struct Mask {
    width: usize,
    height: usize,
    data: Vec<u8>,
}

/// From and to, in pixels.
type Span = (usize, usize);

impl Mask {
    fn fill(&mut self, x: Span, y: Span, value: u8) {
        let end = x.1.min(self.width);
        for row in y.0..y.1.min(self.height) {
            if let Some(pixels) = self
                .data
                .get_mut(row * self.width + x.0..row * self.width + end)
            {
                pixels.fill(value);
            }
        }
    }

    /// Adds every point for which `inside` holds, with 64 samples for each pixel.
    fn shape(&mut self, inside: impl Fn(f32, f32) -> bool) {
        const SIDE: usize = 8;
        let at = |pixel: usize, sample: usize| pixel as f32 + (sample as f32 + 0.5) / SIDE as f32;
        for y in 0..self.height {
            for x in 0..self.width {
                let hits = (0..SIDE * SIDE)
                    .filter(|n| inside(at(x, n % SIDE), at(y, n / SIDE)))
                    .count();
                let value = (hits * 255 / (SIDE * SIDE)) as u8;
                let pixel = &mut self.data[y * self.width + x];
                *pixel = value.max(*pixel);
            }
        }
    }

    fn line(&mut self, from: (usize, usize), to: (usize, usize), thickness: usize) {
        let (x0, y0) = (from.0 as f32, from.1 as f32);
        let (dx, dy) = (to.0 as f32 - x0, to.1 as f32 - y0);
        // Distance to the line, compared without a root.
        let limit = (dx * dx + dy * dy) * (thickness * thickness) as f32 / 4.0;
        self.shape(|x, y| {
            let cross = (x - x0) * dy - (y - y0) * dx;
            cross * cross <= limit
        });
    }
}

/// A line of this thickness in the middle.
fn middle(length: usize, thickness: usize) -> Span {
    let start = length.saturating_sub(thickness) / 2;
    (start, start + thickness)
}

/// The two parts of a double line.
fn double(length: usize, thickness: usize) -> [Span; 2] {
    let start = length.saturating_sub(3 * thickness) / 2;
    [
        (start, start + thickness),
        (start + 2 * thickness, start + 3 * thickness),
    ]
}

fn band(length: usize, thickness: usize, weight: u16) -> Span {
    let thickness = if weight == HEAVY {
        2 * thickness
    } else {
        thickness
    };
    middle(length, thickness)
}

fn lines(mask: &mut Mask, arms: u16, thickness: usize) {
    let [left, right, up, down] = [12, 8, 4, 0].map(|shift| arms >> shift & 0xf);
    let (width, height) = (mask.width, mask.height);
    for (weight, other, first) in [(left, right, true), (right, left, false)] {
        for (y, x) in arm(weight, other, [up, down], first, width, height, thickness) {
            mask.fill(x, y, 255);
        }
    }
    for (weight, other, first) in [(up, down, true), (down, up, false)] {
        for (x, y) in arm(
            weight,
            other,
            [left, right],
            first,
            height,
            width,
            thickness,
        ) {
            mask.fill(x, y, 255);
        }
    }
}

/// The rectangles of one arm, as (across, along). `first`: it comes from the left or
/// the top. `cross` are the arms that it meets, that at 0 first.
fn arm(
    weight: u16,
    other: u16,
    cross: [u16; 2],
    first: bool,
    length: usize,
    breadth: usize,
    thickness: usize,
) -> Vec<(Span, Span)> {
    let tracks = double(length, thickness);
    // Where the arm ends: at the near or the far part of a double line that it
    // meets, at the far side of a single one, or in the middle.
    let near = if first { tracks[0].1 } else { tracks[1].0 };
    let far = if first { tracks[1].1 } else { tracks[0].0 };
    let single = || {
        let single = cross.into_iter().max().unwrap_or(0);
        if single == 0 {
            return length / 2;
        }
        let band = band(length, thickness, single);
        if first { band.1 } else { band.0 }
    };
    let along = |end: usize| if first { (0, end) } else { (end, length) };
    match weight {
        0 => Vec::new(),
        DOUBLE => double(breadth, thickness)
            .into_iter()
            .enumerate()
            .map(|(side, across)| {
                let end = if cross[side] == DOUBLE {
                    near
                } else if cross[1 - side] == DOUBLE {
                    far
                } else {
                    single()
                };
                (across, along(end))
            })
            .collect(),
        _ => {
            let end = match cross {
                [DOUBLE, DOUBLE] if other == 0 => near,
                [DOUBLE, DOUBLE] => length / 2,
                [DOUBLE, _] | [_, DOUBLE] => far,
                _ => single(),
            };
            vec![(band(breadth, thickness, weight), along(end))]
        }
    }
}

fn dashes(mask: &mut Mask, code: u32, thickness: usize) {
    let weight = if code.is_multiple_of(2) { LIGHT } else { HEAVY };
    let upright = code / 2 % 2 == 1;
    let count = match code {
        0x2504..=0x2507 => 3,
        0x2508..=0x250b => 4,
        _ => 2,
    };
    let (length, breadth) = if upright {
        (mask.height, mask.width)
    } else {
        (mask.width, mask.height)
    };
    let across = band(breadth, thickness, weight);
    let gap = (length / count / 3).max(1);
    for n in 0..count {
        let start = n * length / count;
        let end = ((n + 1) * length / count).saturating_sub(gap);
        let along = (start, end.max(start + 1));
        if upright {
            mask.fill(across, along, 255);
        } else {
            mask.fill(along, across, 255);
        }
    }
}

/// A quarter of a circle between the middle of two edges, with straight ends.
fn arc(mask: &mut Mask, code: u32, thickness: usize) {
    let (width, height) = (mask.width, mask.height);
    let (x_line, y_line) = (middle(width, thickness), middle(height, thickness));
    let half = thickness as f32 / 2.0;
    let (cx, cy) = (x_line.0 as f32 + half, y_line.0 as f32 + half);
    let right = matches!(code, 0x256d | 0x2570);
    let down = matches!(code, 0x256d | 0x256e);
    let room_x = if right { width as f32 - cx } else { cx };
    let room_y = if down { height as f32 - cy } else { cy };
    let radius = room_x.min(room_y);
    let inner = (radius - half).max(0.0);
    let outer = radius + half;
    // Seen from the corner in which the arc lies, both axes point to its centre.
    mask.shape(|x, y| {
        let x = if right { x - cx } else { cx - x };
        let y = if down { y - cy } else { cy - y };
        if x > radius || y > radius {
            return (x > radius && y.abs() <= half) || (y > radius && x.abs() <= half);
        }
        let (x, y) = (radius - x, radius - y);
        let distance = x * x + y * y;
        inner * inner <= distance && distance <= outer * outer
    });
}

fn block(mask: &mut Mask, code: u32) {
    let (width, height) = (mask.width, mask.height);
    let eighths = |length: usize, n: u32| (length * n as usize + 4) / 8;
    // The halves of quadrants and of half blocks meet at the same pixel.
    let (left, lower) = (eighths(width, 4), height - eighths(height, 4));
    let mut quadrants = |upper_left, upper_right, lower_left, lower_right| {
        for (on, x, y) in [
            (upper_left, (0, left), (0, lower)),
            (upper_right, (left, width), (0, lower)),
            (lower_left, (0, left), (lower, height)),
            (lower_right, (left, width), (lower, height)),
        ] {
            if on {
                mask.fill(x, y, 255);
            }
        }
    };
    match code {
        0x2580 => quadrants(true, true, false, false),
        0x2590 => quadrants(false, true, false, true),
        0x2596 => quadrants(false, false, true, false),
        0x2597 => quadrants(false, false, false, true),
        0x2598 => quadrants(true, false, false, false),
        0x2599 => quadrants(true, false, true, true),
        0x259a => quadrants(true, false, false, true),
        0x259b => quadrants(true, true, true, false),
        0x259c => quadrants(true, true, false, true),
        0x259d => quadrants(false, true, false, false),
        0x259e => quadrants(false, true, true, false),
        0x259f => quadrants(false, true, true, true),
        0x2581..=0x2588 => {
            let top = height - eighths(height, code - 0x2580);
            mask.fill((0, width), (top, height), 255);
        }
        0x2589..=0x258f => {
            mask.fill((0, eighths(width, 0x2590 - code)), (0, height), 255);
        }
        0x2591..=0x2593 => {
            let shade = [64, 128, 191][code as usize - 0x2591];
            mask.fill((0, width), (0, height), shade);
        }
        0x2594 => mask.fill((0, width), (0, eighths(height, 1).max(1)), 255),
        _ => mask.fill((width - eighths(width, 1).max(1), width), (0, height), 255),
    }
}

fn powerline(mask: &mut Mask, code: u32, thickness: usize) {
    let (width, height) = (mask.width, mask.height);
    let tip = if code < 0xe0b2 { width } else { 0 };
    let (w, h) = (width as f32, height as f32);
    if code.is_multiple_of(2) {
        mask.shape(|x, y| {
            let x = if tip == 0 { w - x } else { x };
            // Twice the distance from the middle, so 0 at the tip and h at the base.
            (2.0 * y - h).abs() * w <= (w - x) * h
        });
    } else {
        // Two lines that meet in the tip. Half pixels do not matter in the middle.
        let base = width - tip;
        let limit = (w * w + h * h / 4.0) * (thickness * thickness) as f32 / 4.0;
        mask.shape(|x, y| {
            let x = (x - base as f32).abs();
            let y = h / 2.0 - (y - h / 2.0).abs();
            let cross = x * h / 2.0 - y * w;
            cross * cross <= limit
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Cells of all sizes from 9 px at scale 1 to 24 px at scale 2, and odd ones.
    const SIZES: [(usize, usize, usize); 9] = [
        (5, 12, 1),
        (6, 13, 1),
        (8, 17, 1),
        (9, 18, 1),
        (10, 21, 1),
        (12, 26, 1),
        (16, 34, 2),
        (17, 37, 2),
        (29, 63, 3),
    ];

    fn edges(c: char, (width, height, thickness): (usize, usize, usize)) -> [Vec<u8>; 4] {
        let mask = draw(c, width, height, thickness);
        assert_eq!(mask.len(), width * height);
        let column = |x: usize| (0..height).map(|y| mask[y * width + x]).collect();
        [
            column(0),
            column(width - 1),
            mask[..width].to_vec(),
            mask[(height - 1) * width..].to_vec(),
        ]
    }

    fn arms(c: char) -> [u16; 4] {
        [12, 8, 4, 0].map(|shift| ARMS[c as usize - 0x2500] >> shift & 0xf)
    }

    #[test]
    fn lines_reach_the_same_pixels_of_an_edge() {
        for size in SIZES {
            // What an arm of each weight looks like at the left and at the top.
            let sample = |c| edges(c, size);
            let (light, heavy, double) = (sample('┼'), sample('╋'), sample('╬'));
            for c in ('\u{2500}'..='\u{257f}').filter(|&c| arms(c) != [0; 4]) {
                let found = edges(c, size);
                for (side, weight) in arms(c).into_iter().enumerate() {
                    let expected = match weight {
                        // Opposite edges of the samples are alike.
                        1 => light[side / 2 * 2].clone(),
                        2 => heavy[side / 2 * 2].clone(),
                        3 => double[side / 2 * 2].clone(),
                        _ => vec![0; found[side].len()],
                    };
                    assert_eq!(found[side], expected, "{c} {size:?} side {side}");
                }
            }
            assert_ne!(light[0], heavy[0], "{size:?}");
            assert_ne!(light[0], double[0], "{size:?}");
        }
    }

    #[test]
    fn arms_meet_in_the_middle() {
        for (width, height, thickness) in SIZES {
            for c in '\u{2500}'..='\u{257f}' {
                if arms(c) == [0; 4] {
                    continue;
                }
                let mask = draw(c, width, height, thickness);
                // Pieces that hang together.
                let mut seen = vec![false; mask.len()];
                let mut pieces = 0;
                for start in 0..mask.len() {
                    if mask[start] == 0 || seen[start] {
                        continue;
                    }
                    pieces += 1;
                    let mut open = vec![start];
                    seen[start] = true;
                    while let Some(at) = open.pop() {
                        let (x, y) = (at % width, at / width);
                        let near = [
                            (x > 0).then(|| at - 1),
                            (x + 1 < width).then(|| at + 1),
                            (y > 0).then(|| at - width),
                            (y + 1 < height).then(|| at + width),
                        ];
                        for next in near.into_iter().flatten() {
                            if mask[next] != 0 && !seen[next] {
                                seen[next] = true;
                                open.push(next);
                            }
                        }
                    }
                }
                let expected = match c {
                    '═' | '║' | '╔' | '╗' | '╚' | '╝' | '╟' | '╢' | '╤' | '╧' => {
                        2
                    }
                    '╠' | '╣' | '╦' | '╩' => 3,
                    '╬' => 4,
                    _ => 1,
                };
                assert_eq!(pieces, expected, "{c} {width}x{height}");
            }
        }
    }

    #[test]
    fn arcs_and_diagonals_continue_lines() {
        for size in SIZES {
            let (width, height, thickness) = size;
            let cross = edges('┼', size);
            for (c, sides) in [('╭', [1, 3]), ('╮', [0, 3]), ('╯', [0, 2]), ('╰', [1, 2])] {
                let found = edges(c, size);
                for side in 0..4 {
                    for (at, (&found, &line)) in found[side].iter().zip(&cross[side]).enumerate() {
                        if !sides.contains(&side) {
                            assert_eq!(found, 0, "{c} {size:?} side {side}");
                        } else if line == 255 {
                            assert!(found >= 180, "{c} {size:?} side {side} at {at}: {found}");
                        } else {
                            assert!(found <= 90, "{c} {size:?} side {side} at {at}: {found}");
                        }
                    }
                }
            }
            let mask = draw('╱', width, height, thickness);
            assert!(
                mask[width - 1] > 0 && mask[(height - 1) * width] > 0,
                "{size:?}"
            );
            assert_eq!((mask[0], mask[width * height - 1]), (0, 0), "{size:?}");
        }
    }

    #[test]
    fn blocks_fill_the_cell_together() {
        for (width, height, thickness) in SIZES {
            let draw = |c| draw(c, width, height, thickness);
            for parts in [
                &['▀', '▄'][..],
                &['▌', '▐'],
                &['▘', '▝', '▖', '▗'],
                &['▚', '▞'],
                &['▙', '▝'],
                &['▟', '▘'],
                &['▛', '▗'],
                &['▜', '▖'],
            ] {
                let mut sum = vec![0u32; width * height];
                for &part in parts {
                    for (sum, value) in sum.iter_mut().zip(draw(part)) {
                        *sum += u32::from(value);
                    }
                }
                assert!(
                    sum.iter().all(|&sum| sum == 255),
                    "{parts:?} {width}x{height}"
                );
            }
            assert!(draw('█').iter().all(|&value| value == 255));
            let ink = |c| draw(c).iter().filter(|&&value| value == 255).count();
            for rising in ["▁▂▃▄▅▆▇█", "▏▎▍▌▋▊▉█"] {
                let inks: Vec<_> = rising.chars().map(ink).collect();
                assert!(inks.is_sorted() && inks[0] > 0, "{rising} {inks:?}");
            }
            for (c, shade) in [('░', 64), ('▒', 128), ('▓', 191)] {
                assert!(draw(c).iter().all(|&value| value == shade), "{c}");
            }
            assert!(ink('▔') > 0 && ink('▕') > 0);
            assert_eq!(draw('▔')[0], 255);
            assert_eq!(draw('▕')[width - 1], 255);
        }
    }

    #[test]
    fn separators_reach_the_edges() {
        for size in SIZES {
            let (width, height, thickness) = size;
            let right = draw('\u{e0b0}', width, height, thickness);
            let left = draw('\u{e0b2}', width, height, thickness);
            // The base touches the cell before at full height.
            let middle = height / 2;
            assert!(right[middle * width] == 255 && right[middle * width + width - 1] > 0);
            assert!(right[0] > 0 && right[(height - 1) * width] > 0);
            assert_eq!(right[width - 1], 0);
            for y in 0..height {
                for x in 0..width {
                    let mirrored = left[y * width + width - 1 - x];
                    assert!(right[y * width + x].abs_diff(mirrored) <= 4, "{size:?}");
                }
            }
            let line = draw('\u{e0b1}', width, height, thickness);
            assert!(line[0] > 0 && line[(height - 1) * width] > 0, "{size:?}");
            assert_eq!(line[middle * width], 0, "{size:?}");
        }
    }

    #[test]
    fn a_wave_continues_in_the_next_cell() {
        for (width, _, thickness) in SIZES {
            let height = 4 * thickness;
            let mask = wave(width, height, thickness);
            for y in 0..height {
                let first = mask[y * width];
                let mirrored = mask[(height - 1 - y) * width + width - 1];
                assert!(first.abs_diff(mirrored) <= 8, "{width}: {first} {mirrored}");
            }
            for x in 0..width {
                assert!(
                    (0..height).any(|y| mask[y * width + x] > 60),
                    "{width} at {x}"
                );
            }
            let row = |y: usize| mask[y * width..][..width].iter().any(|&value| value > 60);
            assert!(row(0) && row(height - 1));
        }
    }
}
