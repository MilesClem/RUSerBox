//! CPU edge coloring for multi-channel signed distance fields.
//!
//! The contour cases follow msdfgen's simple coloring algorithm at v1.13
//! (1874bcf7d9624ccc85b4bc9a85d78116f690f35b). The color assignment is
//! deterministic and preserves contour winding and Bézier geometry. See
//! `third_party/msdfgen-MIT.txt` for the attribution.

use std::fmt;

use crate::{Edge, GlyphOutline, Point};

mod boundary {
    //! Finds the effective nonzero-fill boundary of flattened glyph geometry.

    use std::collections::HashSet;
    use std::ops::{Add, Mul, Sub};

    use super::{EdgeChannels, RasterEdge};
    use crate::Point;

    // The shader uses f32. Snap both sides of a crossing to the same endpoint
    // when rebuilding the boundary, well below the curve approximation tolerance.
    const SNAP: f64 = 1_000_000.0;
    const EPS: f64 = 1e-9;

    #[derive(Clone, Copy)]
    struct Point64(f64, f64);

    impl Point64 {
        fn dot(self, other: Self) -> f64 {
            self.0 * other.0 + self.1 * other.1
        }

        fn cross(self, other: Self) -> f64 {
            self.0 * other.1 - self.1 * other.0
        }

        fn quantize(self) -> [i64; 2] {
            [
                (self.0 * SNAP).round() as i64,
                (self.1 * SNAP).round() as i64,
            ]
        }
    }

    impl From<Point> for Point64 {
        fn from(point: Point) -> Self {
            Self(f64::from(point.x), f64::from(point.y))
        }
    }

    impl Add for Point64 {
        type Output = Self;

        fn add(self, other: Self) -> Self {
            Self(self.0 + other.0, self.1 + other.1)
        }
    }

    impl Sub for Point64 {
        type Output = Self;

        fn sub(self, other: Self) -> Self {
            Self(self.0 - other.0, self.1 - other.1)
        }
    }

    impl Mul<f64> for Point64 {
        type Output = Self;

        fn mul(self, scale: f64) -> Self {
            Self(self.0 * scale, self.1 * scale)
        }
    }

    #[derive(Clone, Copy)]
    struct Line {
        a: Point64,
        b: Point64,
        d: Point64,
        squared: f64,
    }

    impl Line {
        fn at(self, t: f64) -> Point64 {
            if t == 1.0 {
                self.b
            } else {
                self.a + self.d * t
            }
        }

        fn distance_squared(self, point: Point64) -> f64 {
            let offset = point - self.a;
            let t = (offset.dot(self.d) / self.squared).clamp(0.0, 1.0);
            let delta = offset - self.d * t;
            delta.dot(delta)
        }
    }

    pub(super) fn normalize(edges: Vec<RasterEdge>, max_edges: usize) -> Option<Vec<RasterEdge>> {
        let lines: Vec<_> = edges
            .iter()
            .map(|edge| {
                let [a, b] = edge.points.map(Point64::from);
                let d = b - a;
                Line {
                    a,
                    b,
                    d,
                    squared: d.dot(d),
                }
            })
            .collect();
        let mut splits = vec![Vec::new(); lines.len()];
        let mut budget = max_edges.checked_sub(lines.len())?;
        for (i, &line) in lines.iter().enumerate() {
            for (j, &other) in lines.iter().enumerate().skip(i + 1) {
                let delta = other.a - line.a;
                let cross = line.d.cross(other.d);
                if cross.abs() > EPS * (line.squared * other.squared).sqrt() {
                    let t = delta.cross(other.d) / cross;
                    let u = delta.cross(line.d) / cross;
                    if in_segment(t) && in_segment(u) {
                        insert_split(&mut splits[i], t, &mut budget)?;
                        insert_split(&mut splits[j], u, &mut budget)?;
                    }
                } else if delta.cross(line.d).abs() <= EPS * line.squared.sqrt() {
                    // Coincident intervals can enter or leave the fill independently
                    // at either original endpoint.
                    for endpoint in [other.a, other.b] {
                        insert_split(
                            &mut splits[i],
                            (endpoint - line.a).dot(line.d) / line.squared,
                            &mut budget,
                        )?;
                    }
                    for endpoint in [line.a, line.b] {
                        insert_split(
                            &mut splits[j],
                            (endpoint - other.a).dot(other.d) / other.squared,
                            &mut budget,
                        )?;
                    }
                }
            }
        }
        let mut changed = splits.iter().any(|points| !points.is_empty());
        let mut boundary = Vec::with_capacity(lines.len());
        let mut seen = HashSet::with_capacity(lines.len());
        for (line, points) in lines.iter().zip(splits) {
            let mut start = 0.0;
            for end in points.into_iter().chain(std::iter::once(1.0)) {
                let middle = line.at((start + end) * 0.5);
                let length = line.squared.sqrt();
                // Keep both probes inside this interval and away from any
                // unrelated contour. Coincident edges are crossed together.
                let mut limit = (length * (end - start) * 0.125).min(0.01);
                for &other in &lines {
                    let distance = other.distance_squared(middle);
                    if distance > EPS * EPS && distance < limit * limit {
                        limit = distance.sqrt() * 0.25;
                    }
                }
                let normal = Point64(-line.d.1, line.d.0) * (limit / length);
                let left = filled(middle + normal, &lines);
                let right = filled(middle - normal, &lines);
                if left == right {
                    changed = true;
                } else {
                    // Rebuild with a uniform orientation around the filled region.
                    let mut endpoints = [line.at(start).quantize(), line.at(end).quantize()];
                    if right {
                        endpoints.swap(0, 1);
                    }
                    if endpoints[0] != endpoints[1] && seen.insert(endpoints) {
                        boundary.push(RasterEdge {
                            points: endpoints.map(|[x, y]| Point {
                                x: (x as f64 / SNAP) as f32,
                                y: (y as f64 / SNAP) as f32,
                            }),
                            tangents: [[0.0; 2]; 2],
                            channels: EdgeChannels::All,
                        });
                    } else {
                        changed = true;
                    }
                }
                start = end;
            }
        }
        // Preserve edge colors and curve tangents for ordinary MSDF shapes. An
        // altered boundary uses a monochrome distance computed by the same GPU pass.
        Some(if changed { boundary } else { edges })
    }

    fn in_segment(t: f64) -> bool {
        (-EPS..=1.0 + EPS).contains(&t)
    }

    fn insert_split(points: &mut Vec<f64>, t: f64, budget: &mut usize) -> Option<()> {
        if t > EPS && t < 1.0 - EPS {
            let index = points.partition_point(|&before| before < t - EPS);
            if points
                .get(index)
                .is_none_or(|&after| (after - t).abs() > EPS)
            {
                *budget = budget.checked_sub(1)?;
                points.insert(index, t);
            }
        }
        Some(())
    }

    fn filled(point: Point64, lines: &[Line]) -> bool {
        let mut winding = 0i32;
        for line in lines {
            let side = line.d.cross(point - line.a);
            if line.a.1 <= point.1 && line.b.1 > point.1 && side > 0.0 {
                winding += 1;
            } else if line.a.1 > point.1 && line.b.1 <= point.1 && side < 0.0 {
                winding -= 1;
            }
        }
        winding != 0
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        fn rectangle(left: f32, right: f32, bottom: f32, top: f32) -> [RasterEdge; 4] {
            let corners = [
                Point { x: left, y: bottom },
                Point {
                    x: right,
                    y: bottom,
                },
                Point { x: right, y: top },
                Point { x: left, y: top },
            ];
            std::array::from_fn(|index| RasterEdge {
                points: [corners[index], corners[(index + 1) % 4]],
                tangents: [[0.0; 2]; 2],
                channels: EdgeChannels::Cyan,
            })
        }

        #[test]
        fn overlap_keeps_union_boundary_and_opposite_winding_preserves_hole() {
            let edges = [rectangle(0.0, 4.0, 0.0, 4.0), rectangle(2.0, 6.0, 0.0, 4.0)].concat();
            let union = normalize(edges, 32).unwrap();
            assert_eq!(union.len(), 8);
            assert!(union.iter().all(|edge| {
                let [a, b] = edge.points;
                edge.channels == EdgeChannels::All && (a.y == b.y || a.x == 0.0 || a.x == 6.0)
            }));

            let hole = rectangle(1.0, 3.0, 1.0, 3.0).map(|mut edge| {
                edge.points.reverse();
                edge
            });
            let ring = normalize([rectangle(0.0, 4.0, 0.0, 4.0), hole].concat(), 32).unwrap();
            assert_eq!(ring.len(), 8);
            assert!(ring.iter().all(|edge| edge.channels == EdgeChannels::Cyan));
        }
    }
}

mod raster {
    use super::{DEFAULT_SMOOTH_TURN_RADIANS, EdgeChannels, boundary, color_outline};
    use crate::{Edge, GlyphOutline, Point};

    const MAX_CURVE_DEPTH: u8 = 8;
    const FLATNESS_PX: f32 = 0.2;
    const MAX_COORDINATE: f32 = 4096.0;

    #[derive(Clone, Copy)]
    pub struct RasterEdge {
        pub points: [Point; 2],
        pub tangents: [[f32; 2]; 2],
        pub channels: EdgeChannels,
    }

    /// Prepare edges for GPU distance-field generation at the outline's pixel scale.
    /// Competing contours use a monochrome field over the effective filled boundary.
    /// Returns `None` for geometry outside the caller's working budget.
    pub fn raster_edges(outline: &GlyphOutline, max_edges: usize) -> Option<Vec<RasterEdge>> {
        let colored = || {
            let colored = color_outline(outline, DEFAULT_SMOOTH_TURN_RADIANS, max_edges).ok()?;
            let mut edges = Vec::new();
            for edge in colored.edges() {
                flatten(edge.edge, edge.channels, &mut edges, max_edges)?;
            }
            boundary::normalize(edges, max_edges)
        };
        colored().or_else(|| {
            // A color partition can exhaust the budget while the original
            // contour can still produce a monochrome field.
            let mut edges = Vec::new();
            for &edge in outline.edges() {
                flatten(edge, EdgeChannels::All, &mut edges, max_edges)?;
            }
            boundary::normalize(edges, max_edges)
        })
    }

    fn flatten(
        edge: Edge,
        channels: EdgeChannels,
        edges: &mut Vec<RasterEdge>,
        max_edges: usize,
    ) -> Option<()> {
        let (&first, tail) = edge.points().split_first()?;
        if edge
            .points()
            .iter()
            .any(|point| !(point.x.abs() <= MAX_COORDINATE && point.y.abs() <= MAX_COORDINATE))
        {
            return None;
        }
        let start = edges.len();
        flatten_bezier(first, tail, channels, 0, edges, max_edges)?;
        if edges.len() > start && channels != EdgeChannels::All {
            edges[start].tangents[0] = edge.endpoint_direction(true).map(|value| value as f32);
            edges.last_mut()?.tangents[1] =
                edge.endpoint_direction(false).map(|value| value as f32);
        }
        Some(())
    }

    fn flatten_bezier(
        first: Point,
        tail: &[Point],
        channels: EdgeChannels,
        depth: u8,
        output: &mut Vec<RasterEdge>,
        max_edges: usize,
    ) -> Option<()> {
        let &last = tail.last()?;
        let dx = last.x - first.x;
        let dy = last.y - first.y;
        let squared = dx * dx + dy * dy;
        let flat = tail[..tail.len() - 1].iter().all(|point| {
            let x = point.x - first.x;
            let y = point.y - first.y;
            if squared < 1e-4 {
                return x.hypot(y) <= FLATNESS_PX;
            }
            let projected = ((x * dx + y * dy) / squared).clamp(0.0, 1.0);
            (x - projected * dx).hypot(y - projected * dy) <= FLATNESS_PX
        });
        if flat {
            if first != last {
                if output.len() == max_edges {
                    return None;
                }
                output.push(RasterEdge {
                    points: [first, last],
                    tangents: [[0.0; 2]; 2],
                    channels,
                });
            }
            return Some(());
        }
        if depth == MAX_CURVE_DEPTH {
            return None;
        }
        match *tail {
            [b, c] => {
                let ab = midpoint(first, b);
                let bc = midpoint(b, c);
                let half = midpoint(ab, bc);
                flatten_bezier(first, &[ab, half], channels, depth + 1, output, max_edges)?;
                flatten_bezier(half, &[bc, c], channels, depth + 1, output, max_edges)
            }
            [b, c, d] => {
                let ab = midpoint(first, b);
                let bc = midpoint(b, c);
                let cd = midpoint(c, d);
                let abc = midpoint(ab, bc);
                let bcd = midpoint(bc, cd);
                let half = midpoint(abc, bcd);
                flatten_bezier(
                    first,
                    &[ab, abc, half],
                    channels,
                    depth + 1,
                    output,
                    max_edges,
                )?;
                flatten_bezier(half, &[bcd, cd, d], channels, depth + 1, output, max_edges)
            }
            _ => None,
        }
    }

    fn midpoint(a: Point, b: Point) -> Point {
        Point {
            x: (a.x + b.x) * 0.5,
            y: (a.y + b.y) * 0.5,
        }
    }
}

pub use raster::{RasterEdge, raster_edges};

/// The maximum smooth deflection in msdfgen's default corner setting.
pub const DEFAULT_SMOOTH_TURN_RADIANS: f64 = std::f64::consts::PI - 3.0;

/// Distance channels influenced by an edge. Bits 0, 1, and 2 are R, G, and B.
#[repr(u8)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EdgeChannels {
    Yellow = 0b011,
    Magenta = 0b101,
    Cyan = 0b110,
    All = 0b111,
}

impl EdgeChannels {
    pub const fn bits(self) -> u8 {
        self as u8
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ColoredEdge {
    pub edge: Edge,
    pub channels: EdgeChannels,
}

#[derive(Debug)]
pub struct ColoredOutline {
    edges: Vec<ColoredEdge>,
    contour_ends: Vec<usize>,
}

impl ColoredOutline {
    pub fn edges(&self) -> &[ColoredEdge] {
        &self.edges
    }

    pub fn contours(&self) -> impl ExactSizeIterator<Item = &[ColoredEdge]> {
        let mut start = 0;
        self.contour_ends.iter().map(move |&end| {
            let contour = &self.edges[start..end];
            start = end;
            contour
        })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ColoringError {
    InvalidSmoothTurn,
    EdgeBudget,
    DegenerateSubdivision,
}

impl fmt::Display for ColoringError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidSmoothTurn => f.write_str("smooth turn must be between 0 and π/2 radians"),
            Self::EdgeBudget => f.write_str("colored outline exceeds the edge budget"),
            Self::DegenerateSubdivision => {
                f.write_str("edge subdivision cannot be represented at outline precision")
            }
        }
    }
}

impl std::error::Error for ColoringError {}

/// Colors a glyph outline for GPU MSDF generation.
///
/// Direction changes above `max_smooth_turn_radians` are corners, as are
/// right-angle and reversing joins. The permitted range is [0, π/2].
/// `max_edges` limits the complete output, including any subdivision
/// required by one-corner contours.
/// Color masks do not change the contour direction or select a fill rule.
pub fn color_outline(
    outline: &GlyphOutline,
    max_smooth_turn_radians: f64,
    max_edges: usize,
) -> Result<ColoredOutline, ColoringError> {
    if !(0.0..=std::f64::consts::FRAC_PI_2).contains(&max_smooth_turn_radians) {
        return Err(ColoringError::InvalidSmoothTurn);
    }
    if outline.edges().len() > max_edges {
        return Err(ColoringError::EdgeBudget);
    }

    let contours = outline.contours();
    let mut result = ColoredOutline {
        edges: Vec::with_capacity(outline.edges().len()),
        contour_ends: Vec::with_capacity(contours.len()),
    };
    let turn_sine = max_smooth_turn_radians.sin();
    let mut corners = Vec::new();
    for contour in contours {
        corners.clear();
        corners.extend(
            contour
                .iter()
                .cycle()
                .skip(contour.len() - 1)
                .zip(contour)
                .enumerate()
                .filter_map(|(index, (previous, next))| {
                    is_corner(previous, next, turn_sine).then_some(index)
                }),
        );

        let output_len = if corners.len() == 1 && contour.len() < 3 {
            3 * contour.len()
        } else {
            contour.len()
        };
        if output_len > max_edges - result.edges.len() {
            return Err(ColoringError::EdgeBudget);
        }
        if output_len > contour.len() {
            color_short_contour(contour, corners[0], &mut result.edges)?;
        } else {
            let start = result.edges.len();
            result
                .edges
                .extend(contour.iter().copied().map(|edge| ColoredEdge {
                    edge,
                    channels: EdgeChannels::All,
                }));
            apply_colors(&mut result.edges[start..], &corners);
        }
        result.contour_ends.push(result.edges.len());
    }
    Ok(result)
}

fn apply_colors(edges: &mut [ColoredEdge], corners: &[usize]) {
    let Some(&first) = corners.first() else {
        // Smooth contours influence all three channels equally.
        return;
    };
    let mut spline = 0;
    for offset in 0..edges.len() {
        let index = (first + offset) % edges.len();
        let channels = if corners.len() == 1 {
            [EdgeChannels::Cyan, EdgeChannels::All, EdgeChannels::Magenta]
                [(3 * offset + 1) / edges.len()]
        } else {
            if corners.get(spline + 1) == Some(&index) {
                spline += 1;
            }
            // Alternate two masks, using the third to close an odd cycle.
            if spline == corners.len() - 1 && !corners.len().is_multiple_of(2) {
                EdgeChannels::Yellow
            } else if spline.is_multiple_of(2) {
                EdgeChannels::Cyan
            } else {
                EdgeChannels::Magenta
            }
        };
        edges[index].channels = channels;
    }
}

fn color_short_contour(
    contour: &[Edge],
    corner: usize,
    output: &mut Vec<ColoredEdge>,
) -> Result<(), ColoringError> {
    let masks = if contour.len() == 1 {
        &[EdgeChannels::Cyan, EdgeChannels::All, EdgeChannels::Magenta][..]
    } else {
        &[
            EdgeChannels::Cyan,
            EdgeChannels::Cyan,
            EdgeChannels::All,
            EdgeChannels::All,
            EdgeChannels::Magenta,
            EdgeChannels::Magenta,
        ][..]
    };
    for (index, edge) in contour.iter().enumerate() {
        let mask_offset = 3 * ((index + contour.len() - corner) % contour.len());
        let segments = match *edge {
            Edge::Line(points) => thirds(points).map(Edge::Line),
            Edge::Quadratic(points) => thirds(points).map(Edge::Quadratic),
            Edge::Cubic(points) => thirds(points).map(Edge::Cubic),
        };
        if segments.iter().any(|segment| {
            let points = segment.points();
            points[1..].iter().all(|point| *point == points[0])
        }) {
            return Err(ColoringError::DegenerateSubdivision);
        }
        output.extend(
            segments
                .into_iter()
                .zip(masks[mask_offset..mask_offset + 3].iter().copied())
                .map(|(edge, channels)| ColoredEdge { edge, channels }),
        );
    }
    Ok(())
}

fn is_corner(previous: &Edge, next: &Edge, turn_sine: f64) -> bool {
    let [ax, ay] = previous.endpoint_direction(false);
    let [bx, by] = next.endpoint_direction(true);
    let dot = ax * bx + ay * by;
    let cross = ax * by - ay * bx;
    dot <= 0.0 || cross.abs() > turn_sine
}

fn thirds<const N: usize>(points: [Point; N]) -> [[Point; N]; 3] {
    let points = points.map(|point| [f64::from(point.x), f64::from(point.y)]);
    let (first, tail) = split(points, 1.0 / 3.0);
    let (middle, last) = split(tail, 0.5);
    [first, middle, last].map(|segment| {
        segment.map(|[x, y]| Point {
            x: x as f32,
            y: y as f32,
        })
    })
}

// De Casteljau subdivision retains the curve and guarantees shared endpoints.
fn split<const N: usize>(mut points: [[f64; 2]; N], t: f64) -> ([[f64; 2]; N], [[f64; 2]; N]) {
    let mut left = [[0.0; 2]; N];
    let mut right = [[0.0; 2]; N];
    left[0] = points[0];
    right[N - 1] = points[N - 1];
    for depth in 1..N {
        for i in 0..N - depth {
            let [ax, ay] = points[i];
            let [bx, by] = points[i + 1];
            points[i] = [ax + (bx - ax) * t, ay + (by - ay) * t];
        }
        left[depth] = points[0];
        right[N - 1 - depth] = points[N - 1 - depth];
    }
    (left, right)
}

#[cfg(test)]
mod tests {
    use skrifa::{DrawnMetrics, PathSink};

    use super::*;
    use crate::{FontFace, OutlineScale, RunDirection, outline::OutlineBuilder};

    fn outline(builder: OutlineBuilder) -> GlyphOutline {
        builder.finish(DrawnMetrics::default()).unwrap()
    }

    fn assert_closed(contour: &[ColoredEdge]) {
        let mut previous = contour.last().unwrap();
        for current in contour {
            assert_eq!(previous.edge.points().last(), current.edge.points().first());
            previous = current;
        }
    }

    #[test]
    fn sharp_corners_have_distinct_masks_including_the_contour_seam() {
        let mut builder = OutlineBuilder::default();
        builder.move_to(0.0, 0.0);
        builder.line_to(6.0, 0.0);
        builder.line_to(6.0, 6.0);
        builder.line_to(0.0, 6.0);
        builder.close();
        builder.move_to(1.0, 1.0);
        builder.line_to(1.0, 4.0);
        builder.line_to(4.0, 1.0);
        builder.close();
        let outline = outline(builder);
        let count = outline.edges().len();
        let colored = color_outline(&outline, DEFAULT_SMOOTH_TURN_RADIANS, count).unwrap();
        assert!(matches!(
            color_outline(&outline, DEFAULT_SMOOTH_TURN_RADIANS, count - 1),
            Err(ColoringError::EdgeBudget)
        ));
        assert_eq!(colored.contours().len(), 2);
        for (original, colored) in outline.contours().zip(colored.contours()) {
            assert_closed(colored);
            assert!(original.iter().eq(colored.iter().map(|edge| &edge.edge)));
            let mut previous = colored.last().unwrap().channels.bits();
            for edge in colored {
                let mask = edge.channels.bits();
                assert_eq!(mask.count_ones(), 2);
                assert_eq!((mask & previous).count_ones(), 1);
                previous = mask;
            }
        }
    }

    #[test]
    fn limiting_tangents_ignore_coincident_endpoint_controls() {
        let edge = Edge::Line([Point { x: -1.0, y: 0.0 }, Point { x: 0.0, y: 0.0 }]);
        let next = Edge::Cubic([
            Point { x: 0.0, y: 0.0 },
            Point { x: 0.0, y: 0.0 },
            Point { x: 1.0, y: 0.0 },
            Point { x: 1.0, y: 1.0 },
        ]);
        assert!(!is_corner(&edge, &next, DEFAULT_SMOOTH_TURN_RADIANS.sin()));
    }

    #[test]
    fn single_cubic_teardrop_subdivision_preserves_the_curve() {
        let mut builder = OutlineBuilder::default();
        builder.move_to(0.0, 0.0);
        builder.curve_to(3.0, 5.0, -3.0, 5.0, 0.0, 0.0);
        builder.close();
        let outline = outline(builder);
        assert_eq!(outline.edges().len(), 1);
        assert!(matches!(
            color_outline(&outline, DEFAULT_SMOOTH_TURN_RADIANS, 2),
            Err(ColoringError::EdgeBudget)
        ));

        let colored = color_outline(&outline, DEFAULT_SMOOTH_TURN_RADIANS, 3).unwrap();
        assert_closed(colored.edges());
        let masks: Vec<_> = colored.edges().iter().map(|part| part.channels).collect();
        assert_eq!(
            masks,
            [EdgeChannels::Cyan, EdgeChannels::All, EdgeChannels::Magenta]
        );

        for (index, segment) in colored.edges().iter().enumerate() {
            assert!(matches!(segment.edge, Edge::Cubic(_)));
            for local_t in [0.0, 0.25, 0.5, 0.75, 1.0] {
                let t = (index as f64 + local_t) / 3.0;
                let expected = cubic_at(outline.edges()[0], t);
                let actual = cubic_at(segment.edge, local_t);
                assert!((expected[0] - actual[0]).abs() < 1e-6);
                assert!((expected[1] - actual[1]).abs() < 1e-6);
            }
        }
    }

    #[test]
    fn subdivision_that_rounds_an_entire_segment_to_one_point_is_rejected() {
        let step = f32::from_bits(1);
        let mut builder = OutlineBuilder::default();
        builder.move_to(0.0, 0.0);
        builder.curve_to(step, step, -step, step, 0.0, 0.0);
        builder.close();
        assert!(matches!(
            color_outline(&outline(builder), DEFAULT_SMOOTH_TURN_RADIANS, 3),
            Err(ColoringError::DegenerateSubdivision)
        ));
    }

    fn cubic_at(edge: Edge, t: f64) -> [f64; 2] {
        let Edge::Cubic(points) = edge else {
            panic!("expected cubic");
        };
        let u = 1.0 - t;
        let coefficients = [u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t];
        let mut value = [0.0; 2];
        for (point, weight) in points.into_iter().zip(coefficients) {
            value[0] += f64::from(point.x) * weight;
            value[1] += f64::from(point.y) * weight;
        }
        value
    }

    #[test]
    fn two_edge_teardrop_keeps_original_contour_order_when_corner_is_second() {
        let mut builder = OutlineBuilder::default();
        builder.move_to(0.0, 0.0);
        builder.line_to(3.0, 0.0);
        builder.curve_to(4.0, 1.0, -1.0, 0.0, 0.0, 0.0);
        builder.close();
        let colored = color_outline(&outline(builder), DEFAULT_SMOOTH_TURN_RADIANS, 6).unwrap();
        assert_eq!(colored.edges().len(), 6);
        assert_closed(colored.edges());
        assert_eq!(colored.edges()[2].channels, EdgeChannels::Magenta);
        assert_eq!(colored.edges()[3].channels, EdgeChannels::Cyan);
        assert_eq!(colored.edges()[0].channels, colored.edges()[5].channels);
        assert!(
            colored.edges()[..3]
                .iter()
                .all(|edge| matches!(edge.edge, Edge::Line(_)))
        );
        assert!(
            colored.edges()[3..]
                .iter()
                .all(|edge| matches!(edge.edge, Edge::Cubic(_)))
        );
    }

    #[test]
    fn bundled_glyphs_preserve_quadratic_edges_and_contour_count() {
        let data: &[u8] = include_bytes!("../../../app/fonts/HackNerdFontMono-Regular.ttf");
        let face = FontFace::new(data, 0).unwrap();
        let scaler = face.scaler(OutlineScale::FontUnits).unwrap();
        let glyphs = face.shape("OA", RunDirection::LeftToRight).unwrap();
        for glyph in glyphs {
            let outline = scaler.outline(glyph.id).unwrap().unwrap();
            let colored = color_outline(&outline, DEFAULT_SMOOTH_TURN_RADIANS, 512).unwrap();
            assert_eq!(colored.contours().len(), 2);
            assert!(
                outline
                    .edges()
                    .iter()
                    .eq(colored.edges().iter().map(|edge| &edge.edge))
            );
            for contour in colored.contours() {
                assert_closed(contour);
            }
        }
        assert!(matches!(
            color_outline(&outline(OutlineBuilder::default()), f64::NAN, 0),
            Err(ColoringError::InvalidSmoothTurn)
        ));
    }
}
