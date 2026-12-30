#[cfg(target_os = "android")]
use std::{cell::RefCell, path::PathBuf};
use std::{collections::HashMap, sync::Arc};

use ruserbox_fonts::msdf::raster_edges;
use ruserbox_fonts::{FontFace, GlyphId, GlyphScaler, OutlineScale, RunDirection, shape_cluster};

use super::{FIELD_RANGE, MAX_OUTLINE_EDGES, OUTLINE_PPEM, TILE};
use crate::graphics::context::Result;
use crate::services::terminal::font::TerminalFont;

const BUNDLED: [&[u8]; 1] = [include_bytes!(
    "../../../fonts/HackNerdFontMono-Regular.ttf"
)];
const MAX_CLUSTERS_PER_FONT: usize = 2048;
const MAX_GLYPHS_PER_CLUSTER: usize = 12;

#[cfg(target_os = "android")]
const MAX_FALLBACK_BYTES: usize = 96 * 1024 * 1024;
#[cfg(target_os = "android")]
const MAX_FALLBACK_FACES: usize = 16;

#[cfg(target_os = "android")]
thread_local! {
    // The maintenance worker owns per-style matchers, independently of the renderer handoff.
    // Indexed by style_bits: bit 0 = bold (700 vs 400), bit 1 = italic.
    static MATCHERS: RefCell<[Option<crate::FontMatcher>; 4]> =
        const { RefCell::new([None, None, None, None]) };
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) struct Glyph {
    // A position in `Fonts::faces` identifies the file, collection index,
    // and variation coordinates for this renderer's lifetime. The atlas
    // uses one fixed unhinted size and field configuration for every face.
    pub face: u8,
    pub id: u32,
}

#[derive(Clone, Copy)]
pub(super) struct Positioned {
    pub glyph: Glyph,
    pub offset: [f32; 2],
    pub advance: f32,
}

struct Face {
    font: FontFace,
    scaler: GlyphScaler,
}

impl Face {
    fn new(font: FontFace) -> Result<Self> {
        let scaler = font.scaler(OutlineScale::Pixels(OUTLINE_PPEM))?;
        Ok(Self { font, scaler })
    }

    fn shape(&self, index: u8, text: &str) -> Option<Arc<[Positioned]>> {
        let shaped = shape_cluster(std::slice::from_ref(&self.font), text, RunDirection::Auto)
            .ok()
            .flatten()?;
        if shaped.glyphs.is_empty() || shaped.glyphs.len() > MAX_GLYPHS_PER_CLUSTER {
            return None;
        }
        // Only outline glyphs can be drawn in the monochrome atlas. Keep
        // zero-advance controls, and substitute a placeholder for bitmap-only text.
        let mut has_outline = false;
        for glyph in &shaped.glyphs {
            if self.scaler.has_outline(glyph.id) {
                has_outline = true;
            } else if glyph.advance != [0, 0] {
                return None;
            }
        }
        if !has_outline {
            return None;
        }
        let scale = OUTLINE_PPEM / f32::from(self.font.units_per_em());
        Some(
            shaped
                .glyphs
                .into_iter()
                .map(|glyph| Positioned {
                    glyph: Glyph {
                        face: index,
                        id: glyph.id.to_u32(),
                    },
                    offset: [
                        glyph.offset[0] as f32 * scale,
                        -(glyph.offset[1] as f32) * scale,
                    ],
                    advance: glyph.advance[0] as f32 * scale,
                })
                .collect(),
        )
    }
}

pub(super) struct Fonts {
    faces: Vec<Face>,
    clusters: [ShapedClusters; BUNDLED.len()],
    #[cfg(target_os = "android")]
    fallback: Vec<crate::AndroidFont>,
    #[cfg(target_os = "android")]
    fallback_files: HashMap<PathBuf, ruserbox_fonts::FontData>,
    #[cfg(target_os = "android")]
    fallback_bytes: usize,
    #[cfg(target_os = "android")]
    noto_cjk: [Option<Option<crate::AndroidFont>>; 2],
}

type ShapedClusters = HashMap<Box<str>, [Option<Arc<[Positioned]>>; 4]>;

fn style_bits(bold: bool, italic: bool) -> usize {
    usize::from(bold) | (usize::from(italic) << 1)
}

impl Fonts {
    pub fn new() -> Result<Self> {
        let faces = BUNDLED
            .into_iter()
            .map(|data| Face::new(FontFace::new(data, 0)?))
            .collect::<Result<_>>()?;
        Ok(Self {
            faces,
            clusters: Default::default(),
            #[cfg(target_os = "android")]
            fallback: Vec::new(),
            #[cfg(target_os = "android")]
            fallback_files: HashMap::new(),
            #[cfg(target_os = "android")]
            fallback_bytes: 0,
            #[cfg(target_os = "android")]
            noto_cjk: [None, None],
        })
    }

    pub fn shape(
        &mut self,
        font: TerminalFont,
        cluster: &str,
        bold: bool,
        italic: bool,
    ) -> Arc<[Positioned]> {
        let index = match font {
            TerminalFont::Hack => 0,
        };
        let style = style_bits(bold, italic);
        if let Some(run) = self.clusters[index]
            .get(cluster)
            .and_then(|slots| slots[style].as_ref())
        {
            return run.clone();
        }
        let mut run = self.faces[index].shape(index as u8, cluster);
        #[cfg(target_os = "android")]
        if run.is_none() {
            run = self.fallback(cluster, bold, italic);
        }
        if run.is_none() {
            run = self.faces[index].shape(index as u8, "□");
        }
        let run = run.unwrap_or_default();
        let clusters = &mut self.clusters[index];
        if clusters.len() == MAX_CLUSTERS_PER_FONT && !clusters.contains_key(cluster) {
            clusters.clear();
        }
        clusters
            .entry(cluster.into())
            .or_insert_with(|| [None, None, None, None])[style] = Some(run.clone());
        run
    }

    #[cfg(target_os = "android")]
    fn fallback(&mut self, cluster: &str, bold: bool, italic: bool) -> Option<Arc<[Positioned]>> {
        use crate::platform::fonts::{
            WEIGHT_BOLD, WEIGHT_REGULAR, find_noto_cjk, is_cjk_cluster, preferred_cjk_locales,
        };

        let target_weight = if bold { WEIGHT_BOLD } else { WEIGHT_REGULAR };
        if is_cjk_cluster(cluster) {
            let slot = usize::from(bold);
            let noto = self.noto_cjk[slot]
                .get_or_insert_with(|| find_noto_cjk(target_weight, preferred_cjk_locales()))
                .clone();
            if let Some(font) = noto
                && let Some(run) = self.shape_with_fallback(font, cluster)
            {
                return Some(run);
            }
        }

        let style = style_bits(bold, italic);
        let font = MATCHERS.with_borrow_mut(|matchers| {
            let matcher = &mut matchers[style];
            if matcher.is_none() {
                let locales = preferred_cjk_locales().join(",");
                *matcher = crate::FontMatcher::new(target_weight, italic, Some(&locales)).ok();
            }
            matcher.as_mut()?.match_cluster(cluster).ok().flatten()
        })?;
        let font = if is_cjk_cluster(cluster) {
            font.with_target_weight(target_weight)
        } else {
            font
        };
        self.shape_with_fallback(font, cluster)
    }

    #[cfg(target_os = "android")]
    fn shape_with_fallback(
        &mut self,
        font: crate::AndroidFont,
        cluster: &str,
    ) -> Option<Arc<[Positioned]>> {
        if let Some(index) = self
            .fallback
            .iter()
            .position(|saved| saved.same_face(&font))
        {
            let index = index + BUNDLED.len();
            return self.faces[index].shape(index as u8, cluster);
        }
        if self.fallback.len() >= MAX_FALLBACK_FACES {
            return None;
        }
        let (data, bytes) = match self.fallback_files.get(font.path()) {
            Some(data) => (data.clone(), 0),
            None => font
                .read_limited(MAX_FALLBACK_BYTES.saturating_sub(self.fallback_bytes))
                .ok()?,
        };
        let new = Face::new(font.face(data.clone()).ok()?).ok()?;
        let run = new.shape(self.faces.len() as u8, cluster);
        if bytes != 0 {
            self.fallback_files.insert(font.path().to_owned(), data);
            self.fallback_bytes += bytes;
        }
        self.faces.push(new);
        self.fallback.push(font);
        run
    }

    pub fn outline(&self, glyph: Glyph) -> Option<Field> {
        let outline = self.faces[usize::from(glyph.face)]
            .scaler
            .outline(GlyphId::new(glyph.id))
            .ok()??;
        let mut segments: Vec<_> = raster_edges(&outline, MAX_OUTLINE_EDGES)?
            .into_iter()
            .map(|edge| {
                let [a, b] = edge.points;
                let [[ax, ay], [bx, by]] = edge.tangents;
                Segment {
                    points: [a.x, -a.y, b.x, -b.y],
                    tangents: [ax, -ay, bx, -by],
                    channels: u32::from(edge.channels.bits()),
                }
            })
            .collect();
        if segments.is_empty() {
            return None;
        }

        let mut min = [f32::INFINITY; 2];
        let mut max = [f32::NEG_INFINITY; 2];
        for line in &segments {
            for point in [
                [line.points[0], line.points[1]],
                [line.points[2], line.points[3]],
            ] {
                for axis in 0..2 {
                    min[axis] = min[axis].min(point[axis]);
                    max[axis] = max[axis].max(point[axis]);
                }
            }
        }
        let margin = FIELD_RANGE + 1.0;
        let offset = min.map(|p| (p - margin).floor());
        let extent = std::array::from_fn(|i| (max[i] + margin - offset[i]).ceil() as u32);
        if extent.iter().any(|side| !(2..=TILE).contains(side)) {
            return None;
        }
        for line in &mut segments {
            for (i, p) in line.points.iter_mut().enumerate() {
                *p -= offset[i % 2];
            }
        }
        Some(Field {
            offset,
            extent,
            segments,
        })
    }
}

pub(super) struct Field {
    pub offset: [f32; 2],
    pub extent: [u32; 2],
    pub segments: Vec<Segment>,
}

#[derive(Clone, Copy)]
pub(super) struct Segment {
    pub points: [f32; 4],
    // Internal subdivision vertices have no tangent extension.
    pub tangents: [f32; 4],
    pub channels: u32,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn caches_shaped_clusters_for_bundled_hack_face() {
        let mut fonts = Fonts::new().unwrap();
        let hack = fonts.shape(TerminalFont::Hack, "A", false, false);
        assert_eq!(hack[0].glyph.face, 0);
        assert!(fonts.outline(hack[0].glyph).is_some());
        assert!(Arc::ptr_eq(
            &hack,
            &fonts.shape(TerminalFont::Hack, "A", false, false)
        ));
    }
}
