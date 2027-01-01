//! A DWG hatch as shapes: a solid one is its fills, a patterned one its
//! boundary's outlines and its pattern's lines.

use acadrust::entities::hatch::HatchStyleType;
use acadrust::entities::Hatch;
use kurbo::Point;

use crate::hatch::generate_dwg_hatch_fill;
use crate::types::{FillEdge, Shape};
use crate::{fill_edges_bbox, flatten_fill_edges, geo, signed_polygon_area};

use super::boundary::{boundary_path_to_edges, hatch_boundary_to_shapes};

/// The shapes of `hatch`, in drawing order.
pub(super) fn hatch_shapes(hatch: &Hatch) -> Vec<Shape> {
    #[cfg(debug_assertions)]
    log_hatch(hatch);

    let mut shapes = Vec::new();
    // Ordered boundaries directly from the DWG's path data (not from the
    // outline shapes), and coarse polygons of them for containment checks
    // and the pattern fill.
    let mut edge_lists: Vec<Vec<FillEdge>> = Vec::new();
    let mut polygons: Vec<Vec<Point>> = Vec::new();
    for path in &hatch.paths {
        // A solid hatch is its fill alone: outlines would be saved as
        // entities of their own and come back once more with every load.
        if !hatch.is_solid {
            shapes.extend(hatch_boundary_to_shapes(path));
        }
        let edges = boundary_path_to_edges(path);
        let polygon = flatten_fill_edges(&edges, 1.0);
        if polygon.len() >= 3 {
            edge_lists.push(edges);
            polygons.push(polygon);
        }
    }

    if !hatch.is_solid && !hatch.pattern.lines.is_empty() {
        for polygon in &polygons {
            shapes.extend(pattern_fill(hatch, polygon));
        }
    }
    if hatch.is_solid {
        shapes.extend(
            fill_regions(&edge_lists, &polygons, hatch.style)
                .into_iter()
                .filter_map(solid_fill),
        );
    }
    shapes
}

#[cfg(debug_assertions)]
fn log_hatch(hatch: &Hatch) {
    eprintln!(
        "HATCH layer={} solid={} pattern={:?} scale={} angle={:.2} paths={} lines={}",
        hatch.common.layer,
        hatch.is_solid,
        hatch.pattern.name,
        hatch.pattern_scale,
        hatch.pattern_angle,
        hatch.paths.len(),
        hatch.pattern.lines.len(),
    );
}

/// One filled area: its outline and the holes cut from it.
struct Region {
    boundary: Vec<FillEdge>,
    holes: Vec<Vec<FillEdge>>,
}

/// Classify a hatch's paths by containment (they do not cross): a path
/// inside an even number of others is filled, and the paths directly inside
/// it are its holes. So an island in a hole is filled again, except in a
/// hatch that fills only its outermost area. `polygons[i]` is
/// `edge_lists[i]` flattened.
fn fill_regions(
    edge_lists: &[Vec<FillEdge>],
    polygons: &[Vec<Point>],
    style: HatchStyleType,
) -> Vec<Region> {
    let mut areas: Vec<(usize, f64)> = polygons
        .iter()
        .enumerate()
        .map(|(i, p)| (i, signed_polygon_area(p).abs()))
        .collect();
    areas.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
    // The paths largest first, without truly degenerate ones (< 1 mm² area).
    let valid: Vec<usize> = areas
        .into_iter()
        .filter(|(_, a)| *a > 1.0)
        .map(|(i, _)| i)
        .collect();

    // The smallest path around each one, and how many there are around it.
    let mut parent: Vec<Option<usize>> = vec![None; polygons.len()];
    let mut depth = vec![0; polygons.len()];
    for (rank, &i) in valid.iter().enumerate() {
        let inside = interior_point(&polygons[i]);
        parent[i] = valid[..rank]
            .iter()
            .rev()
            .copied()
            .find(|&larger| geo::point_in_polygon(inside, &polygons[larger]));
        depth[i] = parent[i].map_or(0, |p| depth[p] + 1);
    }

    valid
        .iter()
        .filter(|&&i| match style {
            HatchStyleType::Outer => depth[i] == 0,
            _ => depth[i] % 2 == 0,
        })
        .map(|&i| Region {
            boundary: edge_lists[i].clone(),
            holes: valid
                .iter()
                .filter(|&&h| parent[h] == Some(i))
                .map(|&h| edge_lists[h].clone())
                .collect(),
        })
        .collect()
}

/// A point inside a polygon: the mean of its vertices, or for a shape that
/// is hollow there (an L or a U) the middle of its widest stretch on a line
/// across it.
fn interior_point(polygon: &[Point]) -> Point {
    let mean = geo::centroid(polygon);
    if geo::point_in_polygon(mean, polygon) {
        return mean;
    }
    // Between two neighbouring vertex heights, so the line meets no vertex.
    let mut heights: Vec<f64> = polygon.iter().map(|p| p.y).collect();
    heights.sort_by(f64::total_cmp);
    let Some(y) = heights
        .windows(2)
        .max_by(|a, b| (a[1] - a[0]).total_cmp(&(b[1] - b[0])))
        .map(|w| (w[0] + w[1]) / 2.0)
    else {
        return mean;
    };
    let mut crossings: Vec<f64> = (0..polygon.len())
        .map(|i| (polygon[i], polygon[(i + 1) % polygon.len()]))
        .filter(|(p, q)| (p.y > y) != (q.y > y))
        .map(|(p, q)| p.x + (q.x - p.x) * (y - p.y) / (q.y - p.y))
        .collect();
    crossings.sort_by(f64::total_cmp);
    crossings
        .as_chunks::<2>()
        .0
        .iter()
        .max_by(|a, b| (a[1] - a[0]).total_cmp(&(b[1] - b[0])))
        .map_or(mean, |span| Point::new((span[0] + span[1]) / 2.0, y))
}

/// The pattern's lines clipped to one boundary path. Each path is filled on
/// its own, whatever contains it.
fn pattern_fill(hatch: &Hatch, polygon: &[Point]) -> Vec<Shape> {
    let (x0, y0, x1, y1) = geo::bounds_of(polygon);
    // Skip degenerate: must have meaningful area in BOTH dimensions
    if x1 - x0 < 10.0 || y1 - y0 < 10.0 {
        return Vec::new();
    }
    // A fill too dense to generate is left out (the rest of the drawing
    // still loads), as AutoCAD does past its own MaxHatch limit.
    generate_dwg_hatch_fill(
        polygon,
        &hatch.pattern,
        hatch.pattern_angle,
        hatch.pattern_scale,
        hatch.is_double,
    )
    .unwrap_or_else(|err| {
        eprintln!(
            "HATCH {:#x} ({}): pattern fill skipped: {err}",
            hatch.common.handle.value(),
            hatch.pattern.name,
        );
        Vec::new()
    })
}

/// A region as a solid fill, or `None` for one too small to matter.
fn solid_fill(region: Region) -> Option<Shape> {
    let Region { boundary, holes } = region;
    let (x0, y0, x1, y1) = fill_edges_bbox(&boundary, &holes);
    if x1 - x0 < 10.0 && y1 - y0 < 10.0 {
        return None;
    }
    Some(Shape::SolidFill { boundary, holes })
}
