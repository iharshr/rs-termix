//! Metrics, glyph cache and fallback.
//!
//! `Fonts` belongs to one terminal and never waits: a character that the bundled
//! face lacks is reported by `Fonts::missing`, and `Fonts::supply` takes the answer.
//! `Finder` finds that answer among the system fonts. It reads files, so it belongs
//! on a thread that all terminals share.
use crate::boxes;
use fontique::{Blob, Collection, CollectionOptions, FallbackKey, FamilyId, SourceCache};
use std::{
    collections::HashMap,
    sync::{Arc, LazyLock},
};
use swash::{
    CacheKey, FontRef,
    scale::{Render, ScaleContext, Source, StrikeWith, image::Content},
    text::{Codepoint, Script},
    zeno::Transform,
};
use unicode_width::UnicodeWidthChar;

static REGULAR: LazyLock<Face> = LazyLock::new(|| {
    let data: &'static [u8] = include_bytes!("../../runtime/fonts/JetBrainsMono-Regular.ttf");
    Face::open(Blob::new(Arc::new(data)), 0, &[]).expect("the bundled font is valid")
});

/// Glyph images of one terminal, with the table that finds them.
const CACHE_BYTES: usize = 4 << 20;
/// By which the memory for images grows. Doubling could take more than the limit.
const CACHE_STEP: usize = CACHE_BYTES / 16;
/// Characters whose face is remembered. More than any text uses, but a server can
/// print every code point there is.
const MAX_CHARS: usize = 1 << 16;
/// Characters that wait for an answer at the same time. Half of the others, so that
/// their answers do not push each other out.
const MAX_WANTED: usize = MAX_CHARS / 2;
/// Pixels for each em. Far outside of every setting and display.
const MAX_EM: f32 = 256.0;

/// Tangent of 14 degrees. The function differs between platforms in the last digit.
const SLANT: f32 = 0.249_328;

/// Font numbers in the cache for what does not come from a font.
const BOXES: u16 = u16::MAX;
const SHAPES: u16 = u16::MAX - 1;
const WAVE: u16 = 0;
const HOLLOW: u16 = 1;
const HOLLOW_WIDE: u16 = 2;

/// A font face. Copies share the data.
#[derive(Clone)]
pub struct Face {
    data: Blob<u8>,
    offset: u32,
    /// Under which `swash` remembers the font.
    key: CacheKey,
    /// Position on the axes of a variable font.
    coords: Arc<[i16]>,
}

impl Face {
    /// The face with this index in the content of a font file.
    pub fn new(data: Vec<u8>, index: usize) -> Option<Self> {
        Self::open(Blob::new(Arc::new(data)), index, &[])
    }

    fn open(data: Blob<u8>, index: usize, axes: &[(u32, f32)]) -> Option<Self> {
        let font = FontRef::from_index(data.data(), index)?;
        let (offset, key) = (font.offset, font.key);
        let coords = font
            .variations()
            .normalized_coords(axes.iter().copied())
            .collect();
        Some(Self {
            data,
            offset,
            key,
            coords,
        })
    }

    fn font(&self) -> FontRef<'_> {
        FontRef {
            data: self.data.data(),
            offset: self.offset,
            key: self.key,
        }
    }

    /// The glyph of a character, if the face has one.
    fn glyph(&self, c: char) -> Option<u16> {
        Some(self.font().charmap().map(c)).filter(|&glyph| glyph != 0)
    }

    fn render(&self, context: &mut ScaleContext, glyph: u16, em: f32, style: Style) -> Image {
        let mut scaler = context
            .builder(self.font())
            .normalized_coords(self.coords.iter())
            .size(em)
            .hint(true)
            .build();
        let mut render = Render::new(&[
            Source::ColorOutline(0),
            Source::ColorBitmap(StrikeWith::BestFit),
            Source::Outline,
            Source::Bitmap(StrikeWith::BestFit),
        ]);
        let (mut slant, mut shift) = (0.0, 0.0);
        if style.bold {
            // This adds twice as much at the right and none at the left.
            let strength = em / 36.0;
            render.embolden(strength);
            shift -= strength;
        }
        if style.italic {
            // Around the middle of a small letter, so that it stays in its cell.
            slant = SLANT;
            shift -= 0.3 * em * SLANT;
        }
        if style != Style::default() {
            render.transform(Some(Transform::new(1.0, 0.0, slant, 1.0, shift, 0.0)));
        }
        let Some(mut image) = render.render(&mut scaler, glyph) else {
            return Image::default();
        };
        let color = image.content == Content::Color;
        if color && matches!(image.source, Source::ColorBitmap(_)) {
            for [r, g, b, a] in image.data.as_chunks_mut::<4>().0 {
                for value in [r, g, b] {
                    *value = (u32::from(*value) * u32::from(*a) / 255) as u8;
                }
            }
        }
        Image {
            width: image.placement.width as usize,
            height: image.placement.height as usize,
            left: image.placement.left,
            top: image.placement.top,
            color,
            data: image.data,
        }
    }
}

impl std::fmt::Debug for Face {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Face({})", self.key.value())
    }
}

#[derive(Default)]
struct Image {
    width: usize,
    height: usize,
    left: i32,
    /// Above the baseline.
    top: i32,
    color: bool,
    data: Vec<u8>,
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Hash)]
pub(crate) struct Style {
    pub(crate) bold: bool,
    pub(crate) italic: bool,
}

/// A glyph in the cache. Valid until the next one is asked for.
#[derive(Clone, Copy)]
pub(crate) struct Glyph {
    start: usize,
    pub(crate) width: usize,
    pub(crate) height: usize,
    /// From the position of the character.
    pub(crate) left: i32,
    /// From the upper edge of the row.
    pub(crate) top: i32,
    /// 0 for most combining characters.
    pub(crate) advance: i32,
    /// Four bytes for each pixel with the colour multiplied, else one of coverage.
    pub(crate) color: bool,
}

/// Number of the face and of the glyph.
type Key = (u16, u16, Style);

#[derive(Clone, Copy)]
enum Found {
    /// `Fonts::missing` has told or will tell.
    Wanted,
    Nowhere,
    /// Number of the face and of the glyph.
    Glyph(u16, u16),
}

/// The faces of one terminal, its cell size and its glyphs.
pub struct Fonts {
    em: f32,
    scale: f32,
    metrics: Metrics,
    /// The bundled one first.
    faces: Vec<Face>,
    chars: HashMap<char, Found>,
    wanted: Vec<char>,
    context: ScaleContext,
    ascii: Box<[Option<Glyph>; 512]>,
    glyphs: HashMap<Key, Glyph>,
    pixels: Vec<u8>,
}

/// In physical pixels.
#[derive(Clone, Copy)]
pub(crate) struct Metrics {
    pub(crate) width: usize,
    pub(crate) height: usize,
    /// From the upper edge of the cell.
    pub(crate) baseline: usize,
    /// Of underlines and light lines.
    pub(crate) line: usize,
    /// Upper edge of a single underline.
    pub(crate) underline: usize,
    pub(crate) strike: usize,
    /// Upper edge and height of a curly underline.
    pub(crate) wave: (usize, usize),
    /// Of the bar and underline cursors.
    pub(crate) cursor: usize,
    /// One logical pixel.
    pub(crate) hair: usize,
}

impl Metrics {
    fn new(em: f32, scale: f32) -> Self {
        let font = REGULAR.font();
        let metrics = font.metrics(&[]).scale(em);
        let advance = font.glyph_metrics(&[]).scale(em);
        let pixels = |length: f32| length.round().max(1.0) as usize;
        let width = pixels(advance.advance_width(font.charmap().map('0')));
        let height = pixels(metrics.ascent + metrics.descent);
        let spare = height as f32 - metrics.ascent - metrics.descent;
        let baseline = pixels(spare / 2.0 + metrics.ascent).min(height);
        let line = pixels(em / 14.0);
        let below = baseline + pixels(-metrics.underline_offset);
        let wave = pixels(em * 0.2).max(3 * line).min(height);
        Self {
            width,
            height,
            baseline,
            line,
            underline: below.min(height.saturating_sub(line)),
            strike: (baseline as f32 - 0.3 * em - line as f32 / 2.0)
                .round()
                .max(0.0) as usize,
            wave: ((baseline + 1).min(height - wave), wave),
            cursor: pixels(em / 8.0),
            hair: pixels(scale),
        }
    }
}

impl Fonts {
    /// `font_px` is the logical em, `scale` the scale factor of the window.
    pub fn new(font_px: f32, scale: f32) -> Self {
        let (em, scale) = sane(font_px, scale);
        Self {
            em,
            scale,
            metrics: Metrics::new(em, scale),
            faces: vec![REGULAR.clone()],
            chars: HashMap::new(),
            wanted: Vec::new(),
            context: ScaleContext::new(),
            ascii: Box::new([None; 512]),
            glyphs: HashMap::new(),
            pixels: Vec::new(),
        }
    }

    /// Another size of the text or scale of the window. The fallback faces stay.
    pub fn resize(&mut self, font_px: f32, scale: f32) {
        let (em, scale) = sane(font_px, scale);
        if (em, scale) != (self.em, self.scale) {
            (self.em, self.scale) = (em, scale);
            self.metrics = Metrics::new(em, scale);
            self.clear();
        }
    }

    /// Width and height of a cell in physical pixels.
    pub fn cell(&self) -> (u32, u32) {
        (self.metrics.width as u32, self.metrics.height as u32)
    }

    /// Characters that were to be drawn since the last call and that the known faces
    /// lack. Their cells stay empty until `supply` is called for them.
    pub fn missing(&mut self) -> Vec<char> {
        std::mem::take(&mut self.wanted)
    }

    /// The answer of `Finder::find`. `None`, or a face without the character: a
    /// hollow box is drawn from now on. Rows with the character are to be drawn again.
    pub fn supply(&mut self, c: char, face: Option<Face>) {
        if matches!(self.chars.get(&c), Some(Found::Glyph(0, _))) {
            return;
        }
        let found = face.and_then(|face| {
            let glyph = face.glyph(c)?;
            let known = self.faces.iter().position(|known| known.key == face.key);
            let number = known.unwrap_or_else(|| {
                self.faces.push(face);
                self.faces.len() - 1
            });
            let number = u16::try_from(number).ok().filter(|&n| n < SHAPES)?;
            Some(Found::Glyph(number, glyph))
        });
        self.remember(c, found.unwrap_or(Found::Nowhere));
    }

    fn remember(&mut self, c: char, found: Found) {
        if self.chars.len() >= MAX_CHARS {
            self.chars.clear();
        }
        self.chars.insert(c, found);
    }

    pub(crate) fn metrics(&self) -> Metrics {
        self.metrics
    }

    /// The pixels of a glyph, without gaps between the rows.
    pub(crate) fn pixels(&self, glyph: &Glyph) -> &[u8] {
        let size = glyph.width * glyph.height * if glyph.color { 4 } else { 1 };
        &self.pixels[glyph.start..glyph.start + size]
    }

    /// How to draw a character. `Err`: a face for it is still being looked for.
    pub(crate) fn glyph(&mut self, c: char, style: Style, wide: bool) -> Result<Glyph, Waiting> {
        let place = (c as usize) | usize::from(style.bold) << 7 | usize::from(style.italic) << 8;
        if c.is_ascii()
            && let Some(glyph) = self.ascii[place]
        {
            return Ok(glyph);
        }
        let key = if boxes::covers(c) {
            (BOXES, c as u16, Style::default())
        } else {
            match self.look_up(c) {
                Found::Glyph(face, glyph) => (face, glyph, style),
                Found::Nowhere if wide => (SHAPES, HOLLOW_WIDE, Style::default()),
                Found::Nowhere => (SHAPES, HOLLOW, Style::default()),
                Found::Wanted => return Err(Waiting),
            }
        };
        let glyph = self.cached(key);
        if c.is_ascii() {
            self.ascii[place] = Some(glyph);
        }
        Ok(glyph)
    }

    /// The one character for a letter and a mark, if the bundled face has it.
    pub(crate) fn composed(&self, base: char, mark: char) -> Option<char> {
        char::compose(base, mark).filter(|&whole| self.faces[0].glyph(whole).is_some())
    }

    /// A curly underline of one cell.
    pub(crate) fn wave(&mut self) -> Glyph {
        self.cached((SHAPES, WAVE, Style::default()))
    }

    fn look_up(&mut self, c: char) -> Found {
        if let Some(found) = self.chars.get(&c) {
            return *found;
        }
        let found = match self.faces[0].glyph(c) {
            Some(glyph) => Found::Glyph(0, glyph),
            None => {
                // Not remembered, so that it is asked for when there is room again.
                if self.wanted.len() >= MAX_WANTED {
                    return Found::Wanted;
                }
                self.wanted.push(c);
                Found::Wanted
            }
        };
        self.remember(c, found);
        found
    }

    fn cached(&mut self, key: Key) -> Glyph {
        if let Some(glyph) = self.glyphs.get(&key) {
            return *glyph;
        }
        let (width, height) = (self.metrics.width, self.metrics.height);
        let mut advance = width as i32;
        // From the upper edge, without a baseline.
        let shape = |width, height, top: usize, data| Image {
            width,
            height,
            left: 0,
            top: -(top as i32),
            color: false,
            data,
        };
        let line = self.metrics.line;
        let (mut image, baseline) = match key {
            (BOXES, code, _) => {
                let c = char::from_u32(code.into()).unwrap_or(' ');
                (
                    shape(width, height, 0, boxes::draw(c, width, height, line)),
                    0,
                )
            }
            (SHAPES, WAVE, _) => {
                let (top, height) = self.metrics.wave;
                (
                    shape(width, height, top, boxes::wave(width, height, line)),
                    0,
                )
            }
            (SHAPES, which, _) => {
                let width = if which == HOLLOW_WIDE {
                    2 * width
                } else {
                    width
                };
                advance = width as i32;
                (self.hollow(width), 0)
            }
            (face, glyph, style) => {
                let face = &self.faces[usize::from(face)];
                let metrics = face.font().glyph_metrics(&face.coords).scale(self.em);
                advance = metrics.advance_width(glyph).round() as i32;
                let image = face.render(&mut self.context, glyph, self.em, style);
                (image, self.metrics.baseline as i32)
            }
        };
        if image.data.len() > CACHE_BYTES / 2 {
            image = Image::default();
        }
        let table = table_bytes(self.glyphs.capacity().max(self.glyphs.len() + 1));
        let end = self.pixels.len() + image.data.len();
        if self.pixels.capacity().max(end) + table > CACHE_BYTES {
            self.clear();
        } else if self.pixels.capacity() < end {
            let most = CACHE_BYTES - table - self.pixels.len();
            self.pixels
                .reserve_exact(image.data.len().max(CACHE_STEP).min(most));
        }
        let glyph = Glyph {
            start: self.pixels.len(),
            width: image.width,
            height: image.height,
            left: image.left,
            top: baseline - image.top,
            advance,
            color: image.color,
        };
        self.pixels.append(&mut image.data);
        self.glyphs.insert(key, glyph);
        glyph
    }

    /// For characters that no font has.
    fn hollow(&self, width: usize) -> Image {
        let line = self.metrics.line;
        let height = (0.73 * self.em).round().max(1.0) as usize;
        let height = height.min(self.metrics.baseline);
        // A gap beside it, or neighbours look like one box.
        let (left, right) = (line.min(width - 1), width.saturating_sub(line).max(1));
        let mut data = vec![0; width * height];
        for (n, value) in data.iter_mut().enumerate() {
            let (x, y) = (n % width, n / width);
            let border = x < left + line || x + line >= right || y < line || y + line >= height;
            if (left..right).contains(&x) && border {
                *value = 255;
            }
        }
        Image {
            width,
            height,
            left: 0,
            top: height as i32 - self.metrics.baseline as i32,
            color: false,
            data,
        }
    }

    /// Gives the memory back: a large table would leave little room for images, and
    /// the other way round.
    fn clear(&mut self) {
        self.ascii.fill(None);
        self.glyphs = HashMap::new();
        self.pixels = Vec::new();
    }
}

/// What a `HashMap` of glyphs with this capacity takes: it fills 7 of 8 places, their
/// number is a power of two, and each has one byte more than its content.
fn table_bytes(capacity: usize) -> usize {
    (capacity * 8 / 7).next_power_of_two() * (size_of::<(Key, Glyph)>() + 1)
}

/// See `Fonts::glyph`.
#[derive(Debug)]
pub(crate) struct Waiting;

fn sane(font_px: f32, scale: f32) -> (f32, f32) {
    let or = |value: f32, other: f32| if value.is_finite() { value } else { other };
    let scale = or(scale, 1.0).clamp(0.1, 16.0);
    ((or(font_px, 13.0) * scale).clamp(1.0, MAX_EM), scale)
}

/// Whether nothing is to be drawn for a character, whatever the fonts say.
pub(crate) fn is_blank(c: char) -> bool {
    c.is_whitespace()
        || c.is_control()
        || matches!(
            c,
            '\u{ad}'
                | '\u{34f}'
                | '\u{61c}'
                | '\u{115f}'..='\u{1160}'
                | '\u{17b4}'..='\u{17b5}'
                | '\u{180b}'..='\u{180f}'
                | '\u{200b}'..='\u{200f}'
                | '\u{202a}'..='\u{202e}'
                | '\u{2060}'..='\u{206f}'
                | '\u{2800}'
                | '\u{3164}'
                | '\u{fe00}'..='\u{fe0f}'
                | '\u{feff}'
                | '\u{ffa0}'
                | '\u{e0000}'..='\u{e0fff}'
        )
}

/// Finds a face for a character that the bundled one lacks. The system fonts are
/// listed at the first question, which takes a moment.
pub struct Finder {
    /// `None` until then.
    fonts: Option<Collection>,
    /// Searched before the system fonts.
    given: Vec<Face>,
    system: bool,
    files: SourceCache,
    context: ScaleContext,
    families: HashMap<FamilyId, Vec<Face>>,
    /// Families in the order in which they are searched.
    orders: HashMap<Class, Arc<[FamilyId]>>,
    known: HashMap<char, Option<Face>>,
}

/// Characters of one class are looked for in the same families.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Class {
    Script(Script),
    Emoji,
    Other,
}

/// Families that programs with icons expect.
const ICONS: [&str; 2] = ["Symbols Nerd Font Mono", "Symbols Nerd Font"];
/// For characters without a script, for which only Linux can name all families.
const SYMBOLS: [&str; 3] = ["Segoe UI Symbol", "Apple Symbols", "Symbola"];

impl Finder {
    /// Searches the fonts of the system.
    pub fn system() -> Self {
        Self::with(Vec::new(), true)
    }

    /// Searches only these faces, in this order.
    pub fn only(faces: Vec<Face>) -> Self {
        Self::with(faces, false)
    }

    fn with(given: Vec<Face>, system: bool) -> Self {
        Self {
            fonts: None,
            given,
            system,
            files: SourceCache::default(),
            context: ScaleContext::new(),
            families: HashMap::new(),
            orders: HashMap::new(),
            known: HashMap::new(),
        }
    }

    /// A face that can draw the character. Reads font files. Answers are remembered,
    /// also that there is none.
    pub fn find(&mut self, c: char) -> Option<Face> {
        if is_blank(c) {
            return None;
        }
        if let Some(known) = self.known.get(&c) {
            return known.clone();
        }
        let found = self.search(c);
        if self.known.len() >= MAX_CHARS {
            self.known.clear();
        }
        self.known.insert(c, found.clone());
        found
    }

    fn search(&mut self, c: char) -> Option<Face> {
        let context = &mut self.context;
        let given = self.given.iter().find(|face| draws(face, context, c));
        if given.is_some() || !self.system {
            return given.cloned();
        }
        self.order(c).iter().find_map(|&family| {
            self.load(family);
            self.families[&family]
                .iter()
                .find(|face| draws(face, &mut self.context, c))
                .cloned()
        })
    }

    fn order(&mut self, c: char) -> Arc<[FamilyId]> {
        use fontique::GenericFamily::{Emoji, Monospace, SansSerif};
        let class = match c.script() {
            Script::Common | Script::Inherited | Script::Unknown => {
                // Wide pictures are those that are meant to be in colour.
                let wide = c.width() == Some(2);
                if wide && c.is_extended_pictographic() {
                    Class::Emoji
                } else {
                    Class::Other
                }
            }
            script => Class::Script(script),
        };
        if let Some(order) = self.orders.get(&class) {
            return order.clone();
        }
        let fonts = self.fonts.get_or_insert_with(|| {
            Collection::new(CollectionOptions {
                shared: false,
                system_fonts: true,
            })
        });
        let mut order: Vec<FamilyId> = Vec::new();
        order.extend(ICONS.iter().filter_map(|name| fonts.family_id(name)));
        match class {
            Class::Script(script) => {
                if let Some(script) = known_script(script) {
                    order.extend(fonts.fallback_families(FallbackKey::new(script, None)));
                }
            }
            Class::Emoji => order.extend(fonts.generic_families(Emoji)),
            Class::Other => {}
        }
        order.extend(fonts.generic_families(Monospace));
        order.extend(SYMBOLS.iter().filter_map(|name| fonts.family_id(name)));
        order.extend(fonts.generic_families(SansSerif));
        order.extend(fonts.generic_families(Emoji));
        let mut seen = std::collections::HashSet::new();
        order.retain(|family| seen.insert(*family));
        let order: Arc<[FamilyId]> = order.into();
        self.orders.insert(class, order.clone());
        order
    }

    /// The faces of a family that come closest to regular ones.
    fn load(&mut self, family: FamilyId) {
        let Some(fonts) = &mut self.fonts else { return };
        self.families.entry(family).or_insert_with(|| {
            let mut faces = Vec::new();
            let mut query = fonts.query(&mut self.files);
            query.set_families([family]);
            query.matches_with(|font| {
                // The first face of a variable family can be a thin one.
                let axes: Vec<_> = font
                    .synthesis
                    .variation_settings()
                    .iter()
                    .map(|(tag, value)| (u32::from_be_bytes(tag.to_be_bytes()), *value))
                    .collect();
                faces.extend(Face::open(font.blob.clone(), font.index as usize, &axes));
                fontique::QueryStatus::Continue
            });
            faces
        });
    }
}

/// Whether the face has the character and we can draw it: `swash` does not know every
/// format of coloured glyphs and leaves those empty.
fn draws(face: &Face, context: &mut ScaleContext, c: char) -> bool {
    face.glyph(c).is_some_and(|glyph| {
        let image = face.render(context, glyph, 24.0, Style::default());
        image.data.iter().any(|&value| value != 0)
    })
}

/// The ISO name of a script, which `swash` does not have: that of the sample text
/// which is written in it.
fn known_script(script: Script) -> Option<fontique::Script> {
    use fontique::ScriptExt;
    static NAMES: LazyLock<Vec<(Script, fontique::Script)>> = LazyLock::new(|| {
        fontique::Script::all_samples()
            .iter()
            .filter_map(|(name, sample)| {
                let written = sample.chars().map(Codepoint::script).find(|script| {
                    !matches!(script, Script::Common | Script::Inherited | Script::Unknown)
                })?;
                Some((written, *name))
            })
            .collect()
    });
    let found = NAMES.iter().find(|(written, _)| *written == script);
    found.map(|(_, name)| *name)
}

#[cfg(test)]
#[path = "../tests/common/font.rs"]
mod font;

#[cfg(test)]
mod tests {
    use super::{
        font::{Shape, build, shape},
        *,
    };
    use fontique::{FontInfoOverride, FontWeight, GenericFamily};

    const FULL: [i16; 4] = [0, 0, 1000, 700];

    /// A finder whose "system" has only these families, with their weight.
    fn finder(families: &[(&str, f32, &[char])]) -> (Finder, HashMap<String, FamilyId>) {
        let mut fonts = Collection::new(CollectionOptions {
            shared: false,
            system_fonts: false,
        });
        let mut ids = HashMap::new();
        for (name, weight, chars) in families {
            // The weight decides the advance, so that tests can tell faces apart.
            let shapes: Vec<_> = chars
                .iter()
                .map(|&c| shape(c, *weight as u16, FULL))
                .collect();
            let added = fonts.register_fonts(
                Blob::new(Arc::new(build(&shapes))),
                Some(FontInfoOverride {
                    family_name: Some(name),
                    weight: Some(FontWeight::new(*weight)),
                    ..FontInfoOverride::default()
                }),
            );
            assert_eq!(added.len(), 1, "the test font is valid");
            ids.insert((*name).to_owned(), added[0].0);
        }
        let mut finder = Finder::system();
        finder.fonts = Some(fonts);
        (finder, ids)
    }

    fn weight(finder: &mut Finder, c: char) -> Option<u16> {
        let face = finder.find(c)?;
        let glyph = face.glyph(c).unwrap();
        Some(face.font().glyph_metrics(&[]).advance_width(glyph) as u16)
    }

    #[test]
    fn families_are_searched_in_the_order_of_the_contract() {
        let all = ['\u{f0219}', '\u{4e00}', '\u{1f600}', '\u{263b}'];
        let (mut finder, ids) = finder(&[
            ("Emoji", 440.0, &all),
            ("Mono", 430.0, &all),
            ("Han", 420.0, &all[1..]),
            ("Symbols Nerd Font", 410.0, &all[..1]),
            ("Symbols Nerd Font Mono", 400.0, &[]),
        ]);
        let fonts = finder.fonts.as_mut().unwrap();
        let mut set = |generic, name| {
            fonts.set_generic_families(generic, [ids[name]].into_iter());
        };
        set(GenericFamily::Emoji, "Emoji");
        set(GenericFamily::Monospace, "Mono");
        let han = fontique::Script::from_bytes(*b"Hani");
        fonts.set_fallbacks(han, [ids["Han"]].into_iter());
        assert_eq!(weight(&mut finder, all[0]), Some(410), "icons first");
        assert_eq!(weight(&mut finder, all[1]), Some(420), "then the script");
        assert_eq!(weight(&mut finder, all[2]), Some(440), "pictures in colour");
        assert_eq!(
            weight(&mut finder, all[3]),
            Some(430),
            "symbols from any font"
        );
        assert_eq!(weight(&mut finder, '\u{4e01}'), None);
        assert!(finder.known[&'\u{4e01}'].is_none(), "remembered");
    }

    #[test]
    fn a_regular_face_is_preferred() {
        let c = ['\u{4e00}'];
        let (mut finder, ids) =
            finder(&[("Han", 100.0, &c), ("Han", 400.0, &c), ("Han", 900.0, &c)]);
        let han = fontique::Script::from_bytes(*b"Hani");
        let fonts = finder.fonts.as_mut().unwrap();
        fonts.set_fallbacks(han, [ids["Han"]].into_iter());
        assert_eq!(weight(&mut finder, c[0]), Some(400));
    }

    #[test]
    fn a_glyph_that_cannot_be_drawn_is_no_answer() {
        // Like the emoji of COLR version 1: there, but without an outline.
        let empty = Shape {
            c: '\u{1f600}',
            advance: 1000,
            ..Shape::default()
        };
        let faces = [empty, shape('\u{1f600}', 700, FULL)]
            .map(|shape| Face::new(build(&[shape]), 0).unwrap());
        let second = faces[1].key;
        let mut finder = Finder::only(faces.to_vec());
        assert_eq!(finder.find('\u{1f600}').unwrap().key, second);
        let mut finder = Finder::only(faces[..1].to_vec());
        assert!(finder.find('\u{1f600}').is_none());
        assert!(finder.fonts.is_none(), "the system fonts are left alone");
    }

    #[test]
    fn scripts_have_their_iso_names() {
        for (c, name) in [
            ('\u{4e00}', "Hani"),
            ('\u{3042}', "Hira"),
            ('\u{30a2}', "Kana"),
            ('\u{ac00}', "Hang"),
            ('\u{5d0}', "Hebr"),
            ('\u{627}', "Arab"),
            ('\u{e01}', "Thai"),
            ('\u{915}', "Deva"),
            ('\u{2801}', "Brai"),
        ] {
            let found = known_script(c.script()).map(|script| script.to_bytes());
            assert_eq!(found.as_ref().map(|name| &name[..]), Some(name.as_bytes()));
        }
    }

    #[test]
    fn broken_font_files_are_refused() {
        let good = build(&[shape('x', 500, FULL)]);
        assert!(Face::new(good.clone(), 0).is_some());
        assert!(Face::new(good.clone(), 1).is_none());
        assert!(Face::new(Vec::new(), 0).is_none());
        assert!(Face::new(vec![0; 100], 0).is_none());
        // Cut anywhere: no panic, whatever can be read of it. `swash` counts on
        // arithmetic that wraps, as in a release build.
        let cuts = if cfg!(debug_assertions) {
            0
        } else {
            good.len()
        };
        for end in 0..cuts {
            if let Some(face) = Face::new(good[..end].to_vec(), 0) {
                let _ = Finder::only(vec![face]).find('x');
            }
        }
    }

    /// Memory of the cache. A place in the table takes 49 bytes, and 7 of 8 are used.
    fn used(fonts: &Fonts) -> usize {
        assert_eq!(size_of::<(Key, Glyph)>(), 48);
        fonts.pixels.capacity() + fonts.glyphs.capacity() * 8 / 7 * 49
    }

    #[test]
    fn many_small_glyphs_do_not_exceed_the_cache() {
        // Small and empty ones, for which the table is most of the memory.
        for size in [0, 700] {
            let chars = '\u{20000}'..='\u{21fff}';
            let shapes: Vec<_> = chars
                .clone()
                .map(|c| shape(c, 500, [0, 0, size, size]))
                .collect();
            let face = Face::new(build(&shapes), 0).unwrap();
            let mut fonts = Fonts::new(9.0, 1.0);
            let (mut most, mut glyphs) = (0, 0);
            for (bold, italic) in [(false, false), (true, false), (false, true), (true, true)] {
                for c in chars.clone() {
                    let style = Style { bold, italic };
                    if fonts.glyph(c, style, false).is_err() {
                        fonts.supply(c, Some(face.clone()));
                        fonts.glyph(c, style, false).unwrap();
                    }
                    most = most.max(used(&fonts));
                    glyphs = glyphs.max(fonts.glyphs.len());
                }
            }
            assert!(most <= CACHE_BYTES, "{size}: {most}");
            // Most of the limit is of use.
            assert!(glyphs > 14_000, "{size}: {glyphs}");
            fonts.clear();
            assert!(used(&fonts) < CACHE_STEP, "the memory is given back");
        }
    }

    #[test]
    fn a_full_list_of_missing_characters_loses_none() {
        let mut fonts = Fonts::new(13.0, 1.0);
        // The two lists do not fill up at the same moment.
        for c in '!'..='\u{4ff}' {
            let _ = fonts.glyph(c, Style::default(), false);
        }
        let mut left: Vec<char> = ('\u{20000}'..='\u{30fff}').collect();
        assert!(left.len() > 2 * MAX_WANTED);
        for _ in 0..4 {
            left.retain(|&c| fonts.glyph(c, Style::default(), false).is_err());
            let asked = fonts.missing();
            assert!(asked.len() <= MAX_WANTED);
            assert_eq!(left.is_empty(), asked.is_empty(), "{} wait", left.len());
            for c in asked {
                fonts.supply(c, None);
            }
        }
        assert!(left.is_empty(), "{} never get an answer", left.len());
    }

    #[test]
    fn answers_do_not_push_each_other_out() {
        // However many characters were known before.
        for before in [0, 1_000, MAX_WANTED, MAX_CHARS - 1_000, MAX_CHARS] {
            let mut fonts = Fonts::new(13.0, 1.0);
            for c in ('\u{40000}'..).take(before) {
                fonts.supply(c, None);
            }
            assert_eq!(fonts.chars.len(), before);
            let asked: Vec<char> = ('\u{20000}'..).take(MAX_WANTED).collect();
            for &c in &asked {
                assert!(fonts.glyph(c, Style::default(), false).is_err());
            }
            assert_eq!(fonts.missing(), asked);
            for &c in &asked {
                fonts.supply(c, None);
            }
            for &c in &asked {
                let known = fonts.glyph(c, Style::default(), false);
                assert!(known.is_ok(), "{before} before: {c:?}");
            }
        }
    }

    #[test]
    fn the_cache_and_the_lists_stay_small() {
        let mut fonts = Fonts::new(24.0, 2.0);
        let shapes: Vec<_> = ('\u{4e00}'..='\u{8fff}')
            .map(|c| shape(c, 1000, [0, -200, 1000, 800]))
            .collect();
        let face = Face::new(build(&shapes), 0).unwrap();
        for c in '\u{4e00}'..='\u{8fff}' {
            assert!(fonts.glyph(c, Style::default(), true).is_err());
            fonts.supply(c, Some(face.clone()));
            let glyph = fonts.glyph(c, Style::default(), true).unwrap();
            assert!(fonts.pixels(&glyph).iter().all(|&value| value == 255));
        }
        assert_eq!(
            fonts.faces.len(),
            2,
            "one face, however often it is supplied"
        );
        assert!(used(&fonts) <= CACHE_BYTES, "{}", used(&fonts));
        assert_eq!(fonts.missing().len(), shapes.len());

        for c in '\u{10000}'..='\u{3ffff}' {
            let _ = fonts.glyph(c, Style::default(), false);
        }
        assert!(fonts.chars.len() <= MAX_CHARS);
    }

    #[test]
    fn missing_characters_do_not_pile_up() {
        // Nobody may ever ask for them.
        let mut fonts = Fonts::new(13.0, 1.0);
        for _ in 0..3 {
            for c in '\u{10000}'..='\u{3ffff}' {
                let _ = fonts.glyph(c, Style::default(), false);
            }
        }
        assert!(fonts.wanted.len() <= MAX_WANTED, "{}", fonts.wanted.len());
    }

    #[test]
    fn a_new_size_forgets_glyphs_but_not_fonts() {
        let mut fonts = Fonts::new(13.0, 1.0);
        let small = fonts.glyph('M', Style::default(), false).unwrap();
        let face = Face::new(build(&[shape('\u{4e00}', 1000, FULL)]), 0).unwrap();
        assert!(fonts.glyph('\u{4e00}', Style::default(), true).is_err());
        fonts.supply('\u{4e00}', Some(face));
        fonts.resize(13.0, 2.0);
        assert_eq!(fonts.cell(), Fonts::new(13.0, 2.0).cell());
        let large = fonts.glyph('M', Style::default(), false).unwrap();
        assert!(large.height > small.height * 3 / 2);
        assert!(fonts.glyph('\u{4e00}', Style::default(), true).is_ok());
        assert_eq!(fonts.missing(), ['\u{4e00}'], "asked for once");
    }
}
