//! What a row looks like, read back from its pixels. Fonts are the bundled one and
//! those that `common/font.rs` makes, never the ones of the machine.
#[path = "common/draw.rs"]
mod draw;
#[path = "common/font.rs"]
mod font;
use draw::*;
use font::{PNG_COLOR, Shape, build, shape};
use rs_termix_term::*;

const SCALES: [f32; 5] = [1.0, 1.25, 1.5, 2.0, 3.0];
const RED: Rgb = Rgb::new(0xcd, 0, 0);

fn mix(under: Rgb, over: Rgb, alpha: u32) -> Rgb {
    let one = |under: u8, over: u8| {
        ((u32::from(under) * (255 - alpha) + u32::from(over) * alpha + 127) / 255) as u8
    };
    Rgb::new(
        one(under.r, over.r),
        one(under.g, over.g),
        one(under.b, over.b),
    )
}

/// The colour that the whole cell has.
fn only(picture: &Picture, column: usize, row: usize) -> Rgb {
    let cell = picture.cell(column, row);
    assert!(
        cell.iter().all(|&pixel| pixel == cell[0]),
        "cell {column}, {row} has more than one colour"
    );
    cell[0]
}

fn has(picture: &Picture, column: usize, row: usize, color: Rgb) -> bool {
    picture.cell(column, row).contains(&color)
}

/// Thickness of lines.
fn line(scale: f32) -> usize {
    ((13.0 * scale / 14.0).round() as usize).max(1)
}

#[test]
fn the_cell_follows_the_font() {
    for (px, scale, cell) in [
        (13.0, 1.0, (8, 17)),
        (13.0, 1.25, (10, 21)),
        (13.0, 1.5, (12, 26)),
        (13.0, 2.0, (16, 34)),
        (9.0, 1.0, (5, 12)),
        (24.0, 1.0, (14, 32)),
    ] {
        assert_eq!(Fonts::new(px, scale).cell(), cell, "{px} px at {scale}");
    }
    // Nonsense gives some cell, and drawing still works.
    for px in [0.0, -5.0, f32::NAN, f32::INFINITY, 0.001, 1e9] {
        for scale in [1.0, 0.0, -1.0, f32::NAN, 1e9] {
            let mut raster = Raster::new(Fonts::new(px, scale));
            let (width, height) = raster.cell();
            assert!((1..=400).contains(&width) && (1..=400).contains(&height));
            let mut core = screen(3, 1, "\x1b[1;3;4:3;9mg\u{301}\x1b[4:2m─\x1b[4:4m\u{4e00}");
            paint(&mut raster, &snap(&mut core));
        }
    }
}

#[test]
fn a_buffer_of_another_size_is_left_alone() {
    let view = snap(&mut screen(4, 1, "text"));
    let mut raster = raster(1.0);
    let size = 4 * 8 * 17 * 3;
    for wrong in [0, 1, size - 1, size + 3, 2 * size] {
        let mut out = vec![7; wrong];
        let colors = view.colors.as_ref().unwrap();
        assert!(!raster.row(&view.rows[0], colors, &mut out), "{wrong}");
        assert!(out.iter().all(|&value| value == 7));
    }
    let colors = view.colors.as_ref().unwrap();
    assert!(raster.row(&Row::default(), colors, &mut []));
    assert!(!raster.row(&Row::default(), colors, &mut [7]));
}

#[test]
fn attributes_choose_the_colours() {
    // A full block shows the colour of the text, a space the one behind it.
    for (style, text, back) in [
        ("0", FOREGROUND, BACKGROUND),
        ("31", RED, BACKGROUND),
        ("1;31", Rgb::new(0xff, 0, 0), BACKGROUND),
        ("1", FOREGROUND, BACKGROUND),
        ("1;91", Rgb::new(0xff, 0, 0), BACKGROUND),
        ("1;37", Rgb::new(0xff, 0xff, 0xff), BACKGROUND),
        ("1;90", Rgb::new(0x7f, 0x7f, 0x7f), BACKGROUND),
        ("1;38;5;100", Rgb::new(135, 135, 0), BACKGROUND),
        ("2", Rgb::new(157, 158, 154), BACKGROUND),
        ("2;31", Rgb::new(136, 0, 0), BACKGROUND),
        ("7", BACKGROUND, FOREGROUND),
        ("7;31;42", Rgb::new(0, 0xcd, 0), RED),
        ("7;2;31;42", Rgb::new(0, 0xcd, 0), Rgb::new(136, 0, 0)),
        ("8;31;42", Rgb::new(0, 0xcd, 0), Rgb::new(0, 0xcd, 0)),
        ("8;4;9;31;42", Rgb::new(0, 0xcd, 0), Rgb::new(0, 0xcd, 0)),
        (
            "38;5;16;48;5;231",
            Rgb::new(0, 0, 0),
            Rgb::new(255, 255, 255),
        ),
        (
            "38;5;67;48;5;244",
            Rgb::new(95, 135, 175),
            Rgb::new(128, 128, 128),
        ),
        (
            "38;2;1;2;3;48;2;4;5;6",
            Rgb::new(1, 2, 3),
            Rgb::new(4, 5, 6),
        ),
    ] {
        let picture = drawn(3, 1, 1.0, &format!("\x1b[{style}m█ \x1b[0m"));
        assert_eq!(only(&picture, 0, 0), text, "{style}");
        assert_eq!(only(&picture, 1, 0), back, "{style}");
        assert_eq!(only(&picture, 2, 0), BACKGROUND, "{style}");
    }
    // Colours that the program changed.
    let picture = drawn(
        3,
        1,
        1.0,
        "\x1b]4;1;#010203\x07\x1b]11;#040506\x07\x1b[31m█ ",
    );
    assert_eq!(only(&picture, 0, 0), Rgb::new(1, 2, 3));
    assert_eq!(only(&picture, 1, 0), Rgb::new(4, 5, 6));
}

#[test]
fn bold_is_heavier_and_italic_leans() {
    for scale in SCALES {
        let picture = drawn(3, 1, scale, "l\x1b[1ml\x1b[0;3ml");
        let ink = |column: usize| -> f64 {
            let cell = picture.cell(column, 0);
            cell.iter().map(|pixel| f64::from(pixel.g)).sum()
        };
        assert!(ink(1) > ink(0) * 1.1, "{scale}: {} {}", ink(0), ink(1));
        // The middle of the ink in the upper and the lower half.
        let middle = |column: usize, lower: bool| {
            let (width, height) = picture.cell;
            let (mut sum, mut weight) = (0.0, 0.0);
            for (n, pixel) in picture.cell(column, 0).iter().enumerate() {
                if (n / width >= height / 2) == lower {
                    let ink = f64::from(pixel.g - BACKGROUND.g);
                    sum += ink * (n % width) as f64;
                    weight += ink;
                }
            }
            sum / weight
        };
        let lean = |column| middle(column, false) - middle(column, true);
        assert!(lean(2) > lean(0) + 0.8 * f64::from(scale), "{scale}");
    }
}

#[test]
fn underlines_have_their_thickness_and_join() {
    for scale in SCALES {
        let thick = line(scale);
        // Blanks, so that nothing else is in the cells.
        let picture = drawn(
            12,
            1,
            scale,
            "\x1b[4;58;5;1m  \x1b[4:2m  \x1b[4:3m  \x1b[4:4m  \x1b[4:5m  \x1b[0m",
        );
        let (width, height) = picture.cell;
        let rows = |column| picture.full_rows(column, 0, RED);
        let single = rows(0);
        assert_eq!(single.len(), thick, "{scale}");
        assert_eq!(rows(1), single, "{scale}");
        let double = rows(2);
        assert_eq!(double.len(), 2 * thick, "{scale}");
        assert_eq!(double[thick] - double[thick - 1], thick + 1, "{scale}");
        assert_eq!(rows(3), double, "{scale}");

        // Curly: ink in every column, also across the border of the cells, and more
        // than one height.
        let at = |x: usize, y: usize| picture.at(x, y) != BACKGROUND;
        let heights = |x: usize| (0..height).filter(|&y| at(x, y)).collect::<Vec<_>>();
        for x in 4 * width..6 * width {
            assert!(!heights(x).is_empty(), "{scale}: gap at {x}");
        }
        let border = (heights(5 * width - 1), heights(5 * width));
        assert!(border.0.iter().any(|y| border.1.contains(y)), "{scale}");
        let all: std::collections::BTreeSet<_> = (4 * width..6 * width).flat_map(heights).collect();
        assert!(all.len() > thick + 1, "{scale}: {all:?}");
        assert!(*all.first().unwrap() > height * 3 / 4, "below the letters");

        // Dots as long as they are high.
        let y = single[0];
        let dots: Vec<bool> = (6 * width..8 * width).map(|x| at(x, y)).collect();
        for (n, &dot) in dots.iter().enumerate() {
            assert_eq!(
                dot,
                ((6 * width + n) / thick).is_multiple_of(2),
                "{scale} at {n}"
            );
        }
        // One dash and one gap in each cell.
        for column in [8, 9] {
            let dash = (0..width).take_while(|x| at(column * width + x, y)).count();
            let gap = (dash..width)
                .take_while(|x| !at(column * width + x, y))
                .count();
            assert!(dash > gap && gap > 0 && dash + gap == width, "{scale}");
        }
        assert_eq!(only(&picture, 10, 0), BACKGROUND);

        // Without a colour of its own it has that of the text.
        let picture = drawn(2, 1, scale, "\x1b[4;32m \x1b[7m ");
        let green = Rgb::new(0, 0xcd, 0);
        assert_eq!(picture.full_rows(0, 0, green), single);
        assert_eq!(picture.full_rows(1, 0, BACKGROUND), single);
    }
}

#[test]
fn strike_through_is_above_the_baseline() {
    for scale in SCALES {
        let picture = drawn(2, 1, scale, "\x1b[9;31m \x1b[0m_");
        let em = 13.0 * scale;
        let rows = picture.full_rows(0, 0, RED);
        assert_eq!(rows.len(), line(scale), "{scale}");
        let middle = (rows[0] + rows[rows.len() - 1] + 1) as f32 / 2.0;
        let baseline = 1.02 * em;
        assert!(
            (baseline - middle - 0.3 * em).abs() <= 1.0,
            "{scale}: {rows:?}"
        );
    }
}

#[test]
fn marks_lie_over_colours_in_order() {
    let at = |column| Cell {
        column,
        row: 0,
        right: false,
    };
    // Both `█x`: the first is an ordinary match, the second the current one.
    let mut core = screen(12, 1, "\x1b[?25l\x1b[31;44m█x\x1b[0;4;31m█x\x1b[0m");
    core.select(Select::Start {
        at: at(0),
        kind: Kind::Characters,
    });
    core.select(Select::Extend { at: at(4) });
    let picture = paint(&mut raster(1.0), &snap(&mut core));
    let selected = Rgb::new(0x46, 0x2e, 0x1a);
    assert_eq!(only(&picture, 0, 0), FOREGROUND, "text loses its colour");
    assert!(has(&picture, 1, 0, selected) && !has(&picture, 1, 0, RED));
    assert!(!has(&picture, 3, 0, RED), "so does the underline");
    assert!(!picture.full_rows(3, 0, FOREGROUND).is_empty());
    assert_eq!(only(&picture, 6, 0), BACKGROUND);

    core.select(Select::Clear);
    core.find("█x", true, Step::Next);
    while core.find_more() {}
    let picture = paint(&mut raster(1.0), &snap(&mut core));
    let blue = Rgb::new(0, 0, 0xee);
    // The last match is the current one. It is selected too, and wins.
    assert_eq!(only(&picture, 2, 0), CURSOR_TEXT);
    assert!(has(&picture, 3, 0, WARN) && !has(&picture, 3, 0, selected));
    assert!(!has(&picture, 3, 0, RED));
    // The other keeps its colours, tinted behind, with a line below.
    assert!(has(&picture, 0, 0, RED));
    assert!(has(&picture, 1, 0, mix(blue, WARN, 0x1f)));
    assert_eq!(picture.full_rows(0, 0, WARN), [16]);
    assert_eq!(picture.full_rows(1, 0, WARN), [16]);

    // A selection over a match hides it, the cursor hides everything.
    let mut view = snap(&mut core);
    let row = &mut view.rows[0];
    row.slots[0].marks = Marks::MATCH | Marks::SELECTED;
    row.slots[2].marks = Marks::MATCH | Marks::SELECTED | Marks::CURRENT;
    row.cursor = Some(Cursor {
        column: 2,
        shape: CursorShape::Block,
        wide: false,
    });
    let picture = paint(&mut raster(1.0), &view);
    assert_eq!(only(&picture, 0, 0), FOREGROUND);
    assert!(!has(&picture, 2, 0, WARN));

    // The link under the pointer.
    let mut core = screen(24, 1, "\x1b[?25lx http://a.example/ x");
    assert!(core.hover(Some(at(5))).is_some());
    let picture = paint(&mut raster(1.0), &snap(&mut core));
    for column in 0..24 {
        let lines = picture.full_rows(column, 0, FOREGROUND).len();
        assert_eq!(lines, usize::from((2..19).contains(&column)), "{column}");
    }
    // An underline of its own stays what it is.
    let mut core = screen(24, 1, "\x1b[?25l\x1b[4:2mx http://a.example/ x");
    let before = paint(&mut raster(1.0), &snap(&mut core));
    assert!(core.hover(Some(at(5))).is_some());
    let view = snap(&mut core);
    assert!(view.rows[0].slots[5].marks.contains(Marks::LINK));
    assert_eq!(before.full_rows(5, 0, FOREGROUND).len(), 2);
    assert!(paint(&mut raster(1.0), &view).data == before.data);
}

/// Contrast as WCAG defines it.
fn contrast(a: Rgb, b: Rgb) -> f64 {
    let light = |color: Rgb| {
        let [r, g, b] = [color.r, color.g, color.b].map(|value| {
            let value = f64::from(value) / 255.0;
            if value <= 0.04045 {
                value / 12.92
            } else {
                ((value + 0.055) / 1.055).powf(2.4)
            }
        });
        0.2126 * r + 0.7152 * g + 0.0722 * b
    };
    let (a, b) = (light(a), light(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

#[test]
fn marked_text_is_readable_on_every_colour() {
    // The corner of a cell is always behind the text, the block is the text.
    let read = |picture: &Picture, column| {
        let text = only(picture, column, 0);
        contrast(text, picture.at((column + 1) * picture.cell.0, 0))
    };
    for back in [0, 1, 15] {
        for text in 0..16 {
            let mut core = screen(4, 1, &format!("\x1b[?25l\x1b[38;5;{text};48;5;{back}m█.█."));
            core.select(Select::All);
            let picture = paint(&mut raster(1.0), &snap(&mut core));
            assert!(read(&picture, 0) >= 10.5, "{text} on {back}");

            core.find("█.", true, Step::Next);
            while core.find_more() {}
            let picture = paint(&mut raster(1.0), &snap(&mut core));
            assert!(read(&picture, 2) >= 11.0, "current, {text} on {back}");
        }
    }
    let mut core = screen(4, 1, "\x1b[?25l█.█.");
    core.find("█.", true, Step::Next);
    while core.find_more() {}
    let picture = paint(&mut raster(1.0), &snap(&mut core));
    assert!(contrast(picture.at(9, 0), FOREGROUND) >= 10.0);
    assert!(contrast(picture.at(9, 16), BACKGROUND) >= 11.0, "the line");
}

#[test]
fn cursors_have_their_shape() {
    for scale in SCALES {
        let draw = |style: u8, focus: bool| {
            let mut core = screen(3, 1, &format!("\x1b[{style} q\x1b[1;2H"));
            core.set_focus(focus);
            paint(&mut raster(scale), &snap(&mut core))
        };
        let (width, height) = draw(2, true).cell;
        let thick = ((13.0 * scale / 8.0).round() as usize).max(1);
        let edge = line(scale);
        type Inside = Box<dyn Fn(usize, usize) -> bool>;
        let shapes: [(u8, bool, Inside); 4] = [
            (2, true, Box::new(|_, _| true)),
            (4, true, Box::new(move |_, y| y >= height - thick)),
            (6, true, Box::new(move |x, _| x < thick)),
            (
                6,
                false,
                Box::new(move |x, y| {
                    x < edge || x >= width - edge || y < edge || y >= height - edge
                }),
            ),
        ];
        for (style, focus, inside) in shapes {
            let picture = draw(style, focus);
            for (n, pixel) in picture.cell(1, 0).into_iter().enumerate() {
                let on = inside(n % width, n / width);
                let expected = if on { CURSOR } else { BACKGROUND };
                assert_eq!(pixel, expected, "{style} {focus} {scale} at {n}");
            }
            assert_eq!(only(&picture, 0, 0), BACKGROUND);
            assert_eq!(only(&picture, 2, 0), BACKGROUND);
        }
    }
    // The character under a block, with its underline.
    let mut core = screen(2, 1, "\x1b[4;31m█\x1b[1;1H");
    let picture = paint(&mut raster(1.0), &snap(&mut core));
    assert_eq!(only(&picture, 0, 0), CURSOR_TEXT);
    // Also if the underline has a colour of its own.
    let mut core = screen(2, 1, "\x1b[4;58;5;1m \x1b[1;1H");
    let picture = paint(&mut raster(1.0), &snap(&mut core));
    assert!(!has(&picture, 0, 0, RED));
    assert_eq!(picture.full_rows(0, 0, CURSOR_TEXT).len(), 1);
    // The bar leaves it alone.
    let mut core = screen(2, 1, "\x1b[6 q\x1b[31m█\x1b[1;1H");
    let picture = paint(&mut raster(1.0), &snap(&mut core));
    assert!(has(&picture, 0, 0, RED) && has(&picture, 0, 0, CURSOR));
    // Hidden by the program.
    let mut core = screen(2, 1, "\x1b[?25l");
    let picture = paint(&mut raster(1.0), &snap(&mut core));
    assert_eq!(only(&picture, 0, 0), BACKGROUND);
}

const HAN: char = '\u{4e00}';

// Without its font a character is empty, so that only the lines are in the picture.
#[test]
fn cursors_and_lines_cover_all_of_a_wide_character() {
    for scale in SCALES {
        let draw = |style: u8, focus: bool| {
            let mut core = screen(3, 1, &format!("\x1b[{style} q{HAN}\x1b[1;1H"));
            core.set_focus(focus);
            paint(&mut raster(scale), &snap(&mut core))
        };
        let on = |picture: &Picture, y: usize| -> Vec<usize> {
            let row = 0..picture.width;
            row.filter(|&x| picture.at(x, y) == CURSOR).collect()
        };
        let under = draw(4, true);
        let (width, height) = under.cell;
        let both: Vec<usize> = (0..2 * width).collect();
        assert_eq!(on(&under, height - 1), both, "{scale}");
        assert!(on(&under, height / 2).is_empty(), "{scale}");
        let hollow = draw(2, false);
        assert_eq!(on(&hollow, 0), both, "{scale}");
        assert_eq!(on(&hollow, height - 1), both, "{scale}");
        let edge = line(scale);
        let sides: Vec<usize> = (0..edge).chain(2 * width - edge..2 * width).collect();
        assert_eq!(on(&hollow, height / 2), sides, "{scale}");

        // The strike-through has the colour of the text, not that of the underline.
        let picture = drawn(3, 1, scale, &format!("\x1b[9;32;58;5;1m{HAN}\x1b[0m"));
        let green = Rgb::new(0, 0xcd, 0);
        let rows = picture.full_rows(0, 0, green);
        assert_eq!(rows.len(), edge, "{scale}");
        assert_eq!(picture.full_rows(1, 0, green), rows, "{scale}");
        assert_eq!(only(&picture, 2, 0), BACKGROUND);
    }
}

/// A raster that has already got its answers.
fn with_font(scale: f32, shapes: &[Shape], chars: &[char]) -> Raster {
    let mut raster = raster(scale);
    let face = Face::new(build(shapes), 0).expect("a valid font");
    // As the font thread does it: only for characters that were asked for.
    let text: String = chars.iter().collect();
    paint(&mut raster, &snap(&mut screen(80, 1, &text)));
    for c in raster.fonts().missing() {
        raster.fonts().supply(c, Some(face.clone()));
    }
    raster
}

#[test]
fn a_missing_character_is_empty_until_its_font_arrives() {
    let mut raster = raster(1.0);
    let mut core = screen(8, 2, &format!("\x1b[?25la{HAN}{HAN}b\nplain"));
    let view = snap(&mut core);
    let picture = paint(&mut raster, &view);
    assert_eq!(picture.complete, [false, true]);
    for column in 1..5 {
        assert_eq!(only(&picture, column, 0), BACKGROUND);
    }
    assert!(picture.cell(0, 0).iter().any(|&pixel| pixel != BACKGROUND));
    assert_eq!(raster.fonts().missing(), [HAN], "asked for once");
    assert_eq!(paint(&mut raster, &view).complete, [false, true]);
    assert!(raster.fonts().missing().is_empty());

    let face = Finder::only(vec![
        Face::new(build(&[shape('x', 1000, [0, 0, 500, 500])]), 0).unwrap(),
        Face::new(build(&[shape(HAN, 1000, [0, 0, 1000, 800])]), 0).unwrap(),
    ])
    .find(HAN);
    assert!(face.is_some());
    raster.fonts().supply(HAN, face);
    let picture = paint(&mut raster, &view);
    assert_eq!(picture.complete, [true, true]);
    for column in 1..5 {
        assert!(has(&picture, column, 0, FOREGROUND), "{column}");
    }
}

#[test]
fn a_character_without_any_font_is_a_hollow_box() {
    for scale in SCALES {
        let mut raster = raster(scale);
        let mut core = screen(6, 1, &format!("\x1b[?25l\u{e123}{HAN}\u{10ffff}"));
        let view = snap(&mut core);
        paint(&mut raster, &view);
        assert_eq!(raster.fonts().missing().len(), 3);
        for c in ['\u{e123}', HAN, '\u{10ffff}'] {
            raster.fonts().supply(c, None);
        }
        let picture = paint(&mut raster, &view);
        assert!(picture.complete[0]);
        let (width, height) = picture.cell;
        let ink = |x: usize, y: usize| picture.at(x, y) == FOREGROUND;
        let y = height / 2;
        let edges = |from: usize, to: usize| {
            let changes = (from + 1..to).filter(|&x| ink(x, y) != ink(x - 1, y));
            changes.count()
        };
        // Two upright lines in each, and a gap to the neighbour.
        assert_eq!(edges(0, width), 4, "{scale}");
        assert_eq!(edges(width, 3 * width), 4, "{scale}");
        assert!(!ink(width - 1, y) && !ink(width, y), "{scale}");
        let first = (width..3 * width).find(|&x| ink(x, y)).unwrap();
        let last = (width..3 * width).rfind(|&x| ink(x, y)).unwrap();
        assert!(
            last - first > width * 3 / 2,
            "{scale}: as wide as its cells"
        );
        assert!(
            raster.fonts().missing().is_empty(),
            "the answer is remembered"
        );
    }
}

#[test]
fn wide_characters_use_two_cells_and_no_more() {
    for scale in SCALES {
        // Much too large in every direction.
        let huge = shape(HAN, 1000, [-3000, -3000, 5000, 5000]);
        let mut raster = with_font(scale, &[huge], &[HAN]);
        let text = format!("\x1b[?25l \x1b[4;31;42m{HAN}\x1b[0m  \n ");
        let picture = paint(&mut raster, &snap(&mut screen(5, 2, &text)));
        for (column, color) in [BACKGROUND, RED, RED, BACKGROUND, BACKGROUND]
            .into_iter()
            .enumerate()
        {
            assert_eq!(only(&picture, column, 0), color, "{scale}: {column}");
        }
        assert_eq!(only(&picture, 1, 1), BACKGROUND, "the row below");

        // A square of one em is in the middle of its two cells.
        let mut raster = with_font(scale, &[shape(HAN, 1000, [0, 0, 1000, 500])], &[HAN]);
        let picture = paint(
            &mut raster,
            &snap(&mut screen(2, 1, &format!("\x1b[?25l{HAN}"))),
        );
        let row = picture.cell.1 / 2;
        let ink = |x: &usize| picture.at(*x, row) != BACKGROUND;
        let left = (0..picture.width).take_while(|x| !ink(x)).count();
        let right = (0..picture.width).rev().take_while(|x| !ink(x)).count();
        assert!(
            left > 0 && left.abs_diff(right) <= 1,
            "{scale}: {left} {right}"
        );
    }
    // A block cursor covers both halves.
    let mut raster = with_font(1.0, &[shape(HAN, 1000, [0, 0, 1000, 500])], &[HAN]);
    let picture = paint(
        &mut raster,
        &snap(&mut screen(4, 1, &format!("{HAN}\x1b[1;1H"))),
    );
    assert_eq!(picture.at(0, 0), CURSOR);
    assert_eq!(picture.at(15, 0), CURSOR);
    assert_eq!(picture.at(16, 0), BACKGROUND);
    assert!(has(&picture, 0, 0, CURSOR_TEXT) && has(&picture, 1, 0, CURSOR_TEXT));
}

#[test]
fn an_icon_may_use_the_empty_cell_after_it() {
    let icon = '\u{f121}';
    let shapes = [
        shape(icon, 1200, [0, 0, 1200, 700]),
        shape('\u{a4d0}', 1200, [0, 0, 1200, 700]),
    ];
    let mut raster = with_font(1.0, &shapes, &[icon, '\u{a4d0}']);
    let mut spills = |text: &str| {
        let core = &mut screen(4, 1, &format!("\x1b[?25l{text}"));
        let picture = paint(&mut raster, &snap(core));
        // Between the parts of a letter, in the column next to the icon.
        assert!(has(&picture, 0, 0, FOREGROUND));
        picture.at(8, 8) == FOREGROUND
    };
    assert!(spills(&format!("{icon} ")));
    assert!(spills(&format!("{icon}\x1b[4m ")));
    assert!(!spills(&format!("{icon}.")));
    assert!(!spills(&format!("{icon}{icon}\x1b[1;2H.")));
    assert!(!spills("\u{a4d0} "), "only icons");
    // At the end of the row, and beside the cursor.
    let picture = paint(
        &mut raster,
        &snap(&mut screen(4, 1, &format!("\x1b[1;4H{icon}"))),
    );
    assert!(picture.complete[0]);
    let picture = paint(&mut raster, &snap(&mut screen(4, 1, &icon.to_string())));
    assert_eq!(only(&picture, 1, 0), CURSOR);

    // Not onto another background, for which its colour was not chosen.
    let mut second = |text: &str, marks: [Marks; 2]| {
        let mut view = snap(&mut screen(4, 1, text));
        for (slot, marks) in view.rows[0].slots.iter_mut().zip(marks) {
            slot.marks = marks;
        }
        let picture = paint(&mut raster, &view);
        let cell = picture.cell(0, 0);
        assert!(cell.iter().any(|&pixel| pixel != cell[0]), "{text:?}");
        let cell = picture.cell(1, 0);
        cell.iter().any(|&pixel| pixel != cell[0])
    };
    let none = [Marks::default(); 2];
    let hidden = format!("\x1b[?25l{icon}");
    assert!(!second(&format!("{icon}\x1b[1;1H"), none), "block cursor");
    assert!(second(&format!("\x1b[6 q{icon}\x1b[1;1H"), none), "bar");
    assert!(!second(&format!("\x1b[?25l\x1b[44m{icon}\x1b[0m "), none));
    assert!(second(&format!("\x1b[?25l\x1b[44m{icon} "), none));
    for mark in [Marks::SELECTED, Marks::CURRENT, Marks::MATCH] {
        assert!(!second(&hidden, [mark, Marks::default()]), "{mark:?}");
    }
    assert!(second(&hidden, [Marks::SELECTED; 2]));
}

#[test]
fn marks_are_drawn_over_their_character() {
    // Composed by the font where it can.
    for scale in SCALES {
        for (parts, whole) in [("e\u{301}", "é"), ("E\u{301}", "É"), ("n\u{303}", "ñ")] {
            let parts = drawn(2, 1, scale, parts);
            assert_eq!(parts.data, drawn(2, 1, scale, whole).data, "{whole}");
        }
    }
    // A letter with a mark that has no character of its own.
    let plain = drawn(2, 1, 2.0, "x");
    let marked = drawn(2, 1, 2.0, "x\u{301}");
    assert!(marked.complete[0]);
    assert_eq!(only(&marked, 1, 0), BACKGROUND);
    let above = |picture: &Picture| {
        let cell = picture.cell(0, 0);
        cell[..picture.cell.0 * (picture.cell.1 / 4)]
            .iter()
            .any(|&pixel| pixel != BACKGROUND)
    };
    assert!(!above(&plain) && above(&marked));
    // A mark without a width lies left of its position: over the character before.
    let mark = '\u{20dd}';
    let zero = shape(mark, 0, [-600, 0, -300, 700]);
    let mut raster = with_font(1.0, &[zero], &['x', mark]);
    let picture = paint(
        &mut raster,
        &snap(&mut screen(4, 1, &format!("\x1b[?25l  {mark}"))),
    );
    assert!(picture.complete[0]);
    assert_eq!(only(&picture, 0, 0), BACKGROUND);
    assert_eq!(picture.at(9, 8), FOREGROUND);
    assert_eq!(picture.at(14, 8), BACKGROUND);
    // Much too large, it stays in the cells of its character.
    let huge = shape(mark, 0, [-3000, -3000, 3000, 3000]);
    let mut raster = with_font(1.0, &[huge], &['x', mark]);
    let text = format!("\x1b[?25l  {mark} {HAN}{mark} ");
    let picture = paint(&mut raster, &snap(&mut screen(7, 1, &text)));
    for column in 0..7 {
        let color = if matches!(column, 1 | 3 | 4) {
            FOREGROUND
        } else {
            BACKGROUND
        };
        assert_eq!(only(&picture, column, 0), color, "{column}");
    }
    // Over a narrow glyph in the middle of two cells it is in the middle too.
    let shapes = [
        shape(HAN, 500, [0, 0, 500, 200]),
        shape(mark, 0, [-500, 400, 0, 700]),
    ];
    let mut raster = with_font(2.0, &shapes, &[HAN, mark]);
    let text = format!("\x1b[?25l{HAN}{mark}");
    let picture = paint(&mut raster, &snap(&mut screen(2, 1, &text)));
    let ink = |y: usize| {
        let row = 0..picture.width;
        let ink: Vec<_> = row.filter(|&x| picture.at(x, y) == FOREGROUND).collect();
        (ink[0], ink[ink.len() - 1])
    };
    // The baseline is at 27 pixels, the em has 26.
    let (base, over) = (ink(24), ink(12));
    assert!(base.0 > 4 && base.1 < 27, "{base:?}");
    assert!(base.0.abs_diff(over.0) <= 1 && base.1.abs_diff(over.1) <= 1);
    // Selectors and joiners are never looked for.
    let mut raster = Raster::new(Fonts::new(13.0, 1.0));
    let text = "a\u{fe0f}b\u{200d}c\u{34f}\u{3000}\u{2800}\u{a0}\u{ad}";
    assert!(paint(&mut raster, &snap(&mut screen(20, 1, text))).complete[0]);
    assert!(raster.fonts().missing().is_empty());
}

#[test]
fn coloured_glyphs_keep_their_colours() {
    let (layered, image) = ('\u{1f600}', '\u{1f680}');
    let shapes = [
        Shape {
            layer: Some([10, 200, 30]),
            ..shape(layered, 1000, [0, 0, 1000, 700])
        },
        Shape {
            c: image,
            advance: 1000,
            png: true,
            ..Shape::default()
        },
    ];
    for scale in [1.0, 2.0] {
        let mut raster = with_font(scale, &shapes, &[layered, image]);
        let text = format!("\x1b[?25l\x1b[31m{layered}{image}");
        let picture = paint(&mut raster, &snap(&mut screen(6, 1, &text)));
        let y = picture.cell.1 / 2;
        let near = |a: Rgb, b: Rgb| {
            a.r.abs_diff(b.r) <= 6 && a.g.abs_diff(b.g) <= 6 && a.b.abs_diff(b.b) <= 6
        };
        let width = picture.cell.0;
        let found = picture.at(width, y);
        assert!(near(found, Rgb::new(10, 200, 30)), "{scale}: {found:?}");
        let [r, g, b] = PNG_COLOR;
        let color = Rgb::new(r, g, b);
        let found = picture.at(2 * width + width / 2, y);
        assert!(near(found, color), "{scale}: {found:?}");
        // The right half lets the background through.
        let found = picture.at(3 * width + width / 2, y);
        assert!(
            near(found, mix(BACKGROUND, color, 128)),
            "{scale}: {found:?}"
        );
        assert!(!picture.data.as_chunks::<3>().0.contains(&[0xcd, 0, 0]));
    }
}

#[test]
fn neighbouring_lines_and_blocks_touch() {
    for px in [9.0, 11.0, 13.0, 16.0, 24.0] {
        for scale in SCALES {
            let mut raster = Raster::new(Fonts::new(px, scale));
            let text = "\x1b[?25l┌┬┐\n├┼┤\n└┴┘\n███";
            let picture = paint(&mut raster, &snap(&mut screen(3, 4, text)));
            let (width, height) = picture.cell;
            let ink = |x, y| picture.at(x, y) == FOREGROUND;
            // One line runs through from the first to the last corner, both ways.
            let through = |line: &dyn Fn(usize) -> bool, end: usize| {
                let first = (0..end).find(|&n| line(n)).unwrap();
                let last = (0..end).rfind(|&n| line(n)).unwrap();
                assert!((first..=last).all(line), "{px} px at {scale}");
                last - first
            };
            let y = (0..height).find(|&y| ink(width + width / 2, y)).unwrap();
            let x = (0..width).find(|&x| ink(x, height + height / 2)).unwrap();
            for row in 0..3 {
                let long = through(&|x| ink(x, row * height + y), 3 * width);
                assert!(long >= 2 * width);
            }
            for column in 0..3 {
                let long = through(&|y| ink(column * width + x, y), 3 * height);
                assert!(long >= 2 * height);
            }
            for column in 0..3 {
                assert_eq!(only(&picture, column, 3), FOREGROUND);
            }
        }
    }
}

#[test]
fn hostile_rows_are_drawn_without_a_panic() {
    let mut seed = 0x2545_f491_4f6c_dd1du64;
    let mut random = move |below: u64| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed % below
    };
    let widths = [Width::Narrow, Width::Wide, Width::Spacer];
    let lines = [
        Underline::None,
        Underline::Single,
        Underline::Double,
        Underline::Curly,
        Underline::Dotted,
        Underline::Dashed,
    ];
    let shapes = [
        CursorShape::Block,
        CursorShape::Hollow,
        CursorShape::Bar,
        CursorShape::Underline,
    ];
    let colors = Colors::new(app_palette());
    let face = Face::new(build(&[shape(HAN, 0, [-9000, -9000, 9000, 9000])]), 0).unwrap();
    let mut rasters = [(9.0, 0.5), (13.0, 1.0), (24.0, 3.0)]
        .map(|(px, scale)| Raster::new(Fonts::new(px, scale)));
    for round in 0..600 {
        let raster = &mut rasters[round % 3];
        let columns = 1 + random(9) as usize;
        let mut any = || {
            let limit = [0x80, 0x3000, 0x1_0000, 0x11_0000][random(4) as usize];
            let c = char::from_u32(random(limit) as u32).unwrap_or(HAN);
            Slot {
                c: if random(8) == 0 { HAN } else { c },
                combining: (random(4) == 0).then(|| vec!['\u{301}', '\0', HAN, '█'].into()),
                fg: Color::Indexed(random(256) as u8),
                bg: Color::Rgb(Rgb::new(random(256) as u8, 0, 0)),
                underline: lines[random(6) as usize],
                underline_color: (random(2) == 0).then_some(Color::Background),
                attrs: Attrs::from_bits(random(256) as u8),
                width: widths[random(3) as usize],
                marks: Marks::from_bits(random(256) as u8),
            }
        };
        let slots = (0..columns).map(|_| any()).collect();
        let row = Row {
            slots,
            cursor: Some(Cursor {
                // Also outside of the row.
                column: random(12) as u16,
                shape: shapes[random(4) as usize],
                wide: random(2) == 0,
            }),
        };
        let (width, height) = raster.cell();
        let mut out = vec![0; columns * (width * height * 3) as usize];
        raster.row(&row, &colors, &mut out);
        for c in raster.fonts().missing() {
            let answer = (random(2) == 0).then(|| face.clone());
            raster.fonts().supply(c, answer);
        }
    }
}
