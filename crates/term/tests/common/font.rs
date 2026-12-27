//! Makes small TrueType fonts, so that tests of the fallback need neither the fonts
//! of the machine nor files that nobody can read. 1,000 units are one em.
#![allow(dead_code)]

#[derive(Clone, Copy, Default)]
pub struct Shape {
    pub c: char,
    pub advance: u16,
    /// Left, lower, right and upper edge of a filled rectangle.
    pub ink: Option<[i16; 4]>,
    /// The rectangle is a layer of this colour (COLR version 0).
    pub layer: Option<[u8; 3]>,
    /// The glyph is an image in the `sbix` table: 20 × 20 pixels at 20 pixels for
    /// each em, the left half `PNG_COLOR`, the right half the same at half strength.
    pub png: bool,
}

pub const PNG_COLOR: [u8; 3] = [200, 40, 80];

#[rustfmt::skip]
const PNG: [u8; 90] = [
    0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48,
    0x44, 0x52, 0x00, 0x00, 0x00, 0x14, 0x00, 0x00, 0x00, 0x14, 0x08, 0x06, 0x00, 0x00,
    0x00, 0x8d, 0x89, 0x1d, 0x0d, 0x00, 0x00, 0x00, 0x21, 0x49, 0x44, 0x41, 0x54, 0x78,
    0xda, 0x63, 0x38, 0xa1, 0x11, 0xf0, 0x9f, 0x48, 0xdc, 0x40, 0x0c, 0x66, 0x18, 0x35,
    0x70, 0xd4, 0xc0, 0x51, 0x03, 0x47, 0x0d, 0x1c, 0x35, 0x70, 0xa4, 0x1a, 0x08, 0x00,
    0x17, 0x37, 0x1f, 0x66, 0x6c, 0x7e, 0xca, 0xd3, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45,
    0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
];

/// A character that is a rectangle.
pub fn shape(c: char, advance: u16, ink: [i16; 4]) -> Shape {
    Shape {
        c,
        advance,
        ink: Some(ink),
        ..Shape::default()
    }
}

#[derive(Default)]
struct Bytes(Vec<u8>);

impl Bytes {
    fn u16(&mut self, values: &[u16]) -> &mut Self {
        for value in values {
            self.0.extend(value.to_be_bytes());
        }
        self
    }

    fn i16(&mut self, values: &[i16]) -> &mut Self {
        for value in values {
            self.0.extend(value.to_be_bytes());
        }
        self
    }

    fn u32(&mut self, values: &[u32]) -> &mut Self {
        for value in values {
            self.0.extend(value.to_be_bytes());
        }
        self
    }

    fn bytes(&mut self, values: &[u8]) -> &mut Self {
        self.0.extend(values);
        self
    }

    fn take(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.0)
    }
}

fn rectangle([left, low, right, high]: [i16; 4]) -> Vec<u8> {
    let mut out = Bytes::default();
    out.i16(&[1, left, low, right, high]).u16(&[3, 0]);
    out.bytes(&[1; 4]);
    out.i16(&[left, 0, right - left, 0]);
    out.i16(&[low, high - low, 0, low - high]);
    out.take()
}

pub fn build(shapes: &[Shape]) -> Vec<u8> {
    let mut shapes = shapes.to_vec();
    shapes.sort_by_key(|shape| shape.c);
    // Glyph 0, one for each character, one for each layer.
    let mut outlines = vec![Vec::new()];
    let mut advances = vec![(500, 0)];
    let mut layers = Vec::new();
    for shape in &shapes {
        let plain = shape.layer.is_none() && !shape.png;
        let ink = shape.ink.filter(|_| plain);
        outlines.push(ink.map(rectangle).unwrap_or_default());
        // The left edge has to be here as well, or the outline is moved.
        advances.push((shape.advance, ink.map_or(0, |ink| ink[0])));
    }
    for (n, shape) in shapes.iter().enumerate() {
        if let (Some(color), Some(ink)) = (shape.layer, shape.ink) {
            layers.push((n as u16 + 1, outlines.len() as u16, color));
            outlines.push(rectangle(ink));
            advances.push((shape.advance, ink[0]));
        }
    }
    let count = outlines.len() as u16;
    let mut out = Bytes::default();

    let mut head = out
        .u16(&[1, 0])
        .u32(&[0x1_0000, 0, 0x5f0f_3cf5])
        .u16(&[3, 1000])
        .take();
    head.extend([0; 16]);
    head.extend(out.i16(&[0, -300, 1500, 1000]).u16(&[0, 8, 2, 1, 0]).take());
    let mut hhea = out.u16(&[1, 0]).i16(&[1000, -300, 0]).take();
    hhea.extend([0; 24]);
    hhea.extend(out.u16(&[count]).take());
    let maxp = out
        .u16(&[1, 0, count, 4, 1, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0])
        .take();
    for (advance, left) in &advances {
        out.u16(&[*advance]).i16(&[*left]);
    }
    let hmtx = out.take();
    out.u16(&[0, 1, 3, 10]).u32(&[12]);
    out.u16(&[12, 0])
        .u32(&[16 + 12 * shapes.len() as u32, 0, shapes.len() as u32]);
    for (n, shape) in shapes.iter().enumerate() {
        out.u32(&[shape.c as u32, shape.c as u32, n as u32 + 1]);
    }
    let cmap = out.take();
    let mut glyf = Vec::new();
    for outline in &outlines {
        out.u32(&[glyf.len() as u32]);
        glyf.extend(outline);
        glyf.resize(glyf.len().next_multiple_of(4), 0);
    }
    let loca = out.u32(&[glyf.len() as u32]).take();
    // Family name "Test".
    let name = out
        .u16(&[0, 1, 18, 3, 1, 0x409, 1, 8, 0])
        .u16(&[0x54, 0x65, 0x73, 0x74])
        .take();

    let mut tables = vec![
        (*b"cmap", cmap),
        (*b"glyf", glyf),
        (*b"head", head),
        (*b"hhea", hhea),
        (*b"hmtx", hmtx),
        (*b"loca", loca),
        (*b"maxp", maxp),
        (*b"name", name),
    ];
    if !layers.is_empty() {
        let many = layers.len() as u16;
        out.u16(&[0, many])
            .u32(&[14, 14 + 6 * u32::from(many)])
            .u16(&[many]);
        for (n, (base, ..)) in layers.iter().enumerate() {
            out.u16(&[*base, n as u16, 1]);
        }
        for (n, (_, layer, _)) in layers.iter().enumerate() {
            out.u16(&[*layer, n as u16]);
        }
        tables.insert(0, (*b"COLR", out.take()));
        out.u16(&[0, many, 1, many]).u32(&[14]).u16(&[0]);
        for (.., [r, g, b]) in &layers {
            out.bytes(&[*b, *g, *r, 255]);
        }
        tables.insert(1, (*b"CPAL", out.take()));
    }
    if shapes.iter().any(|shape| shape.png) {
        out.u16(&[1, 1]).u32(&[1, 12]).u16(&[20, 72]);
        let mut at = 4 + 4 * (u32::from(count) + 1);
        out.u32(&[at]);
        let mut images = Vec::new();
        for glyph in 0..usize::from(count) {
            if glyph > 0 && shapes.get(glyph - 1).is_some_and(|shape| shape.png) {
                images.extend([0; 4]);
                images.extend(b"png ");
                images.extend(PNG);
                at += 8 + PNG.len() as u32;
            }
            out.u32(&[at]);
        }
        tables.push((*b"sbix", out.bytes(&images).take()));
    }

    out.u32(&[0x1_0000]).u16(&[tables.len() as u16, 0, 0, 0]);
    let mut at = 12 + 16 * tables.len();
    for (tag, table) in &tables {
        out.bytes(tag).u32(&[0, at as u32, table.len() as u32]);
        at += table.len().next_multiple_of(4);
    }
    for (_, table) in &tables {
        out.bytes(table);
        out.0.resize(out.0.len().next_multiple_of(4), 0);
    }
    out.take()
}
