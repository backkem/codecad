//! A [`Document`] as a DWG (or DXF), or laid over an existing DWG.

use std::collections::{HashMap, HashSet};

use acadrust::document::CadDocument;
use acadrust::entities::{self as ae, EntityType};
use acadrust::tables::linetype::{LineType, LineTypeElement};
use acadrust::tables::{BlockRecord, TableEntry};
use acadrust::types::line_weight::LineWeight;
use acadrust::types::{Vector2, Vector3};
use anyhow::{Context, Result};
use kurbo::{Affine, Point};

use crate::document::{BlockDef, Document, DrawEntity, Layer};
use crate::flatten_bezpath_adaptive;
use crate::types::{FillEdge, LinetypeDef, Shape};

use super::boundary::fill_edges_to_boundary_path;
use super::color;
use super::xdata::{attach_attrs, attach_transparency, XdataApps};

/// Export a Document as DWG bytes (no filesystem access needed).
pub fn export_dwg_bytes(doc: &Document) -> Result<Vec<u8>> {
    let cad = build_cad_document(doc)?;
    acadrust::DwgWriter::write_to_vec(&cad).with_context(|| "writing DWG to bytes")
}

/// Save a Document as a DWG file via acadrust, or as a DXF file when `path`
/// ends with `.dxf`.
pub fn save_dwg(doc: &Document, path: &str) -> Result<()> {
    let cad = build_cad_document(doc)?;
    if path.ends_with(".dxf") {
        acadrust::DxfWriter::new(&cad)
            .write_to_file(path)
            .with_context(|| format!("writing DXF to {path}"))
    } else {
        acadrust::DwgWriter::write_to_file(path, &cad)
            .with_context(|| format!("writing DWG to {path}"))
    }
}

/// Save a Document as a DWG overlay on top of an existing DWG file.
///
/// Loads the original DWG via acadrust (preserving all AutoCAD infrastructure:
/// object dictionaries, layouts, handle maps, class definitions), then adds
/// layers and entities from `doc` that match the given layer prefixes.
/// This produces DWGs that AutoCAD, BricsCAD, and other strict readers accept.
pub fn save_dwg_overlay(
    doc: &Document,
    original_dwg_path: &str,
    output_path: &str,
    overlay_layer_prefixes: &[&str],
) -> Result<()> {
    // Load the original DWG preserving all infrastructure
    let mut cad = acadrust::DwgReader::from_file(original_dwg_path)
        .and_then(|mut r| r.read())
        .with_context(|| format!("reading base DWG {original_dwg_path}"))?;

    // Determine which of our entities are overlay entities (by layer prefix)
    let is_overlay = |layer: &str| -> bool {
        overlay_layer_prefixes
            .iter()
            .any(|pfx| layer.starts_with(pfx))
    };

    let overlay: Vec<&DrawEntity> = doc
        .entities
        .iter()
        .filter(|e| is_overlay(&e.layer))
        .collect();

    // Add overlay layers that don't exist yet
    let mut linetypes: Vec<&str> = overlay
        .iter()
        .filter_map(|e| e.linetype.as_deref())
        .collect();
    for layer in doc.layers.iter().filter(|l| is_overlay(&l.name)) {
        if cad.layers.get(&layer.name).is_none() {
            add_layer(&mut cad, layer);
            linetypes.push(&layer.linetype);
        }
    }
    // and the linetypes they and the overlay entities name
    for name in linetypes {
        if let (None, Some(def)) = (cad.line_types.get(name), doc.linetypes.get(name)) {
            add_linetype(&mut cad, name, def);
        }
    }

    let apps = XdataApps::register(&mut cad, doc);

    // Add the blocks overlay entities use that don't exist yet
    let used = used_blocks(doc, &overlay);
    for (name, def) in by_name(&doc.blocks) {
        if used.contains(name) && cad.block_records.get(name).is_none() {
            add_block(&mut cad, name, def, &apps);
        }
    }
    for ent in overlay {
        add_entity(&mut cad, ent, &apps)?;
    }

    acadrust::DwgWriter::write_to_file(output_path, &cad)
        .with_context(|| format!("writing overlay DWG to {output_path}"))
}

fn build_cad_document(doc: &Document) -> Result<CadDocument> {
    let mut cad = CadDocument::with_version(acadrust::types::DxfVersion::AC1015);
    set_header(&mut cad);

    for (name, def) in by_name(&doc.linetypes) {
        // These are already in acadrust's default tables.
        if !["Continuous", "ByLayer", "ByBlock"].contains(&name) {
            add_linetype(&mut cad, name, def);
        }
    }
    for layer in doc.layers.iter().filter(|l| l.name != "0") {
        add_layer(&mut cad, layer);
    }

    // Attributes go into extended data under one registered application.
    let apps = XdataApps::register(&mut cad, doc);

    for (name, def) in by_name(&doc.blocks) {
        add_block(&mut cad, name, def, &apps);
    }
    for ent in &doc.entities {
        add_entity(&mut cad, ent, &apps)?;
    }

    if let Some((min, max)) = model_extents(doc) {
        cad.header.model_space_extents_min = min;
        cad.header.model_space_extents_max = max;
    }
    Ok(cad)
}

/// The names of the blocks that `entities` insert, directly or nested in
/// another block.
fn used_blocks<'a>(doc: &'a Document, entities: &[&'a DrawEntity]) -> HashSet<&'a str> {
    let inserted = |shape: &'a Shape| match shape {
        Shape::BlockInsert { block_name, .. } => Some(block_name.as_str()),
        _ => None,
    };
    let mut used = HashSet::new();
    let mut open: Vec<&str> = entities.iter().filter_map(|e| inserted(&e.shape)).collect();
    while let Some(name) = open.pop() {
        if used.insert(name) {
            let shapes = doc.blocks.get(name).into_iter().flat_map(|b| &b.shapes);
            open.extend(shapes.filter_map(|(shape, _, _)| inserted(shape)));
        }
    }
    used
}

/// A table's entries by name, so the same document always gives the same
/// bytes (handles are numbered in the order entries are written).
fn by_name<T>(table: &HashMap<String, T>) -> Vec<(&str, &T)> {
    let mut entries: Vec<(&str, &T)> = table.iter().map(|(k, v)| (k.as_str(), v)).collect();
    entries.sort_unstable_by_key(|(name, _)| *name);
    entries
}

/// Header fixes for AutoCAD compatibility.
fn set_header(cad: &mut CadDocument) {
    // Set current layer to "0" (AutoCAD rejects null current_layer_handle)
    if let Some(layer0) = cad.layers.get("0") {
        cad.header.current_layer_handle = layer0.handle;
    }
    // Units: millimeters / metric
    cad.header.insertion_units = 4; // 4 = mm
    cad.header.measurement = 1; // 1 = metric

    // Model space limits (reasonable default for architectural drawings in mm)
    cad.header.model_space_limits_min = Vector2::new(0.0, 0.0);
    cad.header.model_space_limits_max = Vector2::new(30000.0, 15000.0);
}

fn add_linetype(cad: &mut CadDocument, name: &str, def: &LinetypeDef) {
    let mut lt = LineType::new(name);
    lt.description = def.description.clone();
    for (i, &val) in def.pattern.iter().enumerate() {
        lt.add_element(if i % 2 == 0 {
            LineTypeElement::dash(val)
        } else {
            LineTypeElement::space(val)
        });
    }
    lt.pattern_length = def.pattern.iter().sum();
    lt.set_handle(cad.allocate_handle());
    let _ = cad.line_types.add(lt);
}

fn add_layer(cad: &mut CadDocument, layer: &Layer) {
    let mut al = acadrust::tables::Layer::new(&layer.name);
    al.color = color::to_dwg(&layer.color);
    if layer.linetype != "Continuous" {
        al.line_type = layer.linetype.clone();
    }
    al.line_weight = line_weight(layer.lineweight);
    al.set_handle(cad.allocate_handle());
    let _ = cad.layers.add(al);
}

/// The lineweights a DWG can hold, in 1/100 mm.
const LINE_WEIGHTS: [i16; 24] = [
    0, 5, 9, 13, 15, 18, 20, 25, 30, 35, 40, 50, 53, 60, 70, 80, 90, 100, 106, 120, 140, 158, 200,
    211,
];

/// The DWG lineweight nearest to `mm`.
fn line_weight(mm: f64) -> LineWeight {
    let off = |w: &i16| (f64::from(*w) - mm * 100.0).abs();
    let nearest = LINE_WEIGHTS
        .into_iter()
        .min_by(|a, b| off(a).total_cmp(&off(b)));
    nearest.map_or(LineWeight::Default, LineWeight::Value)
}

/// Write a block definition as a block record and its shapes. The DWG BLOCK
/// base point stays [0, 0], so the shapes are moved to be relative to the
/// block's insert point.
///
/// Pattern from acadrust examples: allocate handles for block record, BLOCK
/// entity, and ENDBLK entity; then add sub-entities with owner_handle set to
/// the block record handle.
fn add_block(cad: &mut CadDocument, name: &str, def: &BlockDef, apps: &XdataApps) {
    let base = def.insert_point;
    let mut br = BlockRecord::new(name);
    let br_handle = cad.allocate_handle();
    br.set_handle(br_handle);
    br.block_entity_handle = cad.allocate_handle();
    br.block_end_handle = cad.allocate_handle();
    let _ = cad.block_records.add(br);

    let moved = (base.x != 0.0 || base.y != 0.0).then(|| Affine::translate((-base.x, -base.y)));
    for (i, (shape, shape_layer, shape_color)) in def.shapes.iter().enumerate() {
        let layer = if shape_layer.is_empty() {
            &def.default_layer
        } else {
            shape_layer
        };
        let color = color::to_dwg_opt(shape_color);
        let entity = match moved {
            Some(offset) => shape_to_entity_type(&shape.transformed(offset), layer, color),
            None => shape_to_entity_type(shape, layer, color),
        };
        if let Some(mut et) = entity {
            et.common_mut().owner_handle = br_handle;
            attach_attrs(&mut et, def.shape_attrs(i), apps);
            let _ = cad.add_entity(et);
        }
    }
}

/// Write one entity to model space with its style and attributes. One that
/// has no DWG form is left out.
fn add_entity(cad: &mut CadDocument, ent: &DrawEntity, apps: &XdataApps) -> Result<()> {
    let color = color::to_dwg_opt(&ent.color);
    if let Some(mut et) = shape_to_entity_type(&ent.shape, &ent.layer, color) {
        apply_style_to_entity(&mut et, ent, apps);
        attach_attrs(&mut et, &ent.attrs, apps);
        cad.add_entity(et)?;
    }
    Ok(())
}

/// Set linetype, lineweight, and transparency on an acadrust EntityType
/// from our DrawEntity style fields.
fn apply_style_to_entity(et: &mut EntityType, ent: &DrawEntity, apps: &XdataApps) {
    let common = et.common_mut();
    if let Some(ref lt) = ent.linetype {
        common.linetype = lt.clone();
    }
    if let Some(lw) = ent.lineweight {
        common.line_weight = line_weight(lw);
    }
    attach_transparency(et, ent.transparency, apps);
}

fn on_layer(mut et: EntityType, layer: &str, color: acadrust::types::Color) -> EntityType {
    let common = et.common_mut();
    common.layer = layer.to_string();
    common.color = color;
    et
}

fn vec3(p: &Point) -> Vector3 {
    Vector3::new(p.x, p.y, 0.0)
}

fn vec2(p: &Point) -> Vector2 {
    Vector2::new(p.x, p.y)
}

/// Convert a Shape to an acadrust EntityType (None for one without points).
pub(super) fn shape_to_entity_type(
    shape: &Shape,
    layer: &str,
    color: acadrust::types::Color,
) -> Option<EntityType> {
    let et = match shape {
        Shape::Line(line) => EntityType::Line(ae::Line::from_coords(
            line.p0.x, line.p0.y, 0.0, line.p1.x, line.p1.y, 0.0,
        )),
        Shape::Circle(circle) => EntityType::Circle(ae::Circle::from_center_radius(
            vec3(&circle.center),
            circle.radius,
        )),
        Shape::Arc {
            center,
            radius,
            start_angle,
            end_angle,
        } => EntityType::Arc(ae::Arc::from_center_radius_angles(
            vec3(center),
            *radius,
            *start_angle,
            *end_angle,
        )),
        Shape::Polyline { points, closed } => lwpolyline(points, *closed),
        Shape::LwPolyline { vertices, closed } => {
            let mut e = ae::LwPolyline::new();
            for v in vertices {
                e.add_point_with_bulge(vec2(&v.point), v.bulge);
            }
            if *closed {
                e.close();
            }
            EntityType::LwPolyline(e)
        }
        Shape::Ellipse {
            center,
            major_axis,
            minor_ratio,
            start_param,
            end_param,
        } => {
            let mut e = ae::Ellipse::from_center_axes(
                vec3(center),
                Vector3::new(major_axis.0, major_axis.1, 0.0),
                *minor_ratio,
            );
            e.start_parameter = *start_param;
            e.end_parameter = *end_param;
            EntityType::Ellipse(e)
        }
        Shape::Spline {
            degree,
            knots,
            control_points,
            closed,
        } => {
            let cps: Vec<Vector3> = control_points.iter().map(vec3).collect();
            let mut e = ae::Spline::from_control_points(*degree, cps);
            e.knots = knots.clone();
            e.flags.closed = *closed;
            EntityType::Spline(e)
        }
        Shape::SolidFill { boundary, holes } => {
            solid_entity(boundary, holes).unwrap_or_else(|| hatch_entity(boundary, holes))
        }
        Shape::CurvePath { path, closed } => {
            let contours = flatten_bezpath_adaptive(path, 0.1);
            // Write only the first contour as the entity type
            let contour = contours.first()?;
            if contour.len() < 2 {
                return None;
            }
            lwpolyline(contour, *closed)
        }
        Shape::Text {
            text,
            position,
            height,
            rotation,
        } => EntityType::Text(ae::Text {
            value: text.clone(),
            insertion_point: vec3(position),
            height: *height,
            rotation: *rotation,
            ..Default::default()
        }),
        Shape::MText {
            text,
            position,
            height,
            rotation,
            ..
        } => EntityType::MText(ae::MText {
            value: text.clone(),
            insertion_point: vec3(position),
            height: *height,
            rotation: *rotation,
            ..Default::default()
        }),
        Shape::BlockInsert {
            block_name,
            position,
            rotation,
            x_scale,
            y_scale,
        } => {
            let mut ins = ae::Insert::new(block_name.as_str(), vec3(position));
            ins.set_x_scale(*x_scale);
            ins.set_y_scale(*y_scale);
            ins.rotation = *rotation;
            EntityType::Insert(ins)
        }
    };
    Some(on_layer(et, layer, color))
}

fn lwpolyline(points: &[Point], closed: bool) -> EntityType {
    let mut e = ae::LwPolyline::from_points(points.iter().map(vec2).collect());
    if closed {
        e.close();
    }
    EntityType::LwPolyline(e)
}

/// Straight-edged triangles/quads without holes (arrowheads, small markers)
/// become DWG SOLID entities: compact, and readers don't drop them as
/// degenerate hatches. `None` for any other fill.
fn solid_entity(boundary: &[FillEdge], holes: &[Vec<FillEdge>]) -> Option<EntityType> {
    if !holes.is_empty() {
        return None;
    }
    let corners = boundary
        .iter()
        .map(|e| match e {
            FillEdge::LineTo(p) => Some(vec3(p)),
            _ => None,
        })
        .collect::<Option<Vec<Vector3>>>()?;
    // SOLID vertex order is "Z" shaped: 1, 2, 4, 3 for a quad.
    match corners[..] {
        [a, b, c] => Some(EntityType::Solid(ae::Solid::new(a, b, c, c))),
        [a, b, c, d] => Some(EntityType::Solid(ae::Solid::new(a, b, d, c))),
        _ => None,
    }
}

fn hatch_entity(boundary: &[FillEdge], holes: &[Vec<FillEdge>]) -> EntityType {
    let mut hatch = ae::Hatch::solid();
    hatch.pattern.name = "SOLID".to_string();
    let mut path = ae::BoundaryPath::external();
    fill_edges_to_boundary_path(boundary, &mut path);
    hatch.add_path(path);
    for hole in holes {
        let mut path = ae::BoundaryPath::new();
        fill_edges_to_boundary_path(hole, &mut path);
        hatch.add_path(path);
    }
    EntityType::Hatch(hatch)
}

/// A box that grows to hold points.
struct Extents {
    min: Point,
    max: Point,
}

impl Extents {
    fn add(&mut self, x: f64, y: f64) {
        if x < self.min.x {
            self.min.x = x;
        }
        if y < self.min.y {
            self.min.y = y;
        }
        if x > self.max.x {
            self.max.x = x;
        }
        if y > self.max.y {
            self.max.y = y;
        }
    }

    fn add_point(&mut self, p: Point) {
        self.add(p.x, p.y);
    }

    fn add_disc(&mut self, center: Point, radius: f64) {
        self.add(center.x - radius, center.y - radius);
        self.add(center.x + radius, center.y + radius);
    }

    fn add_shape(&mut self, shape: &Shape, blocks: &HashMap<String, BlockDef>) {
        match shape {
            Shape::Line(l) => {
                self.add_point(l.p0);
                self.add_point(l.p1);
            }
            Shape::Circle(c) => self.add_disc(c.center, c.radius),
            Shape::Arc { center, radius, .. } => self.add_disc(*center, *radius),
            Shape::Polyline { points, .. } => points.iter().for_each(|p| self.add_point(*p)),
            Shape::LwPolyline { vertices, .. } => {
                vertices.iter().for_each(|v| self.add_point(v.point))
            }
            Shape::Ellipse {
                center, major_axis, ..
            } => {
                let r = (major_axis.0.powi(2) + major_axis.1.powi(2)).sqrt();
                self.add_disc(*center, r);
            }
            Shape::Spline { control_points, .. } => {
                control_points.iter().for_each(|p| self.add_point(*p))
            }
            Shape::Text { position, .. } | Shape::MText { position, .. } => {
                self.add_point(*position)
            }
            Shape::SolidFill { boundary, .. } => {
                for edge in boundary {
                    match edge {
                        FillEdge::LineTo(p) => self.add_point(*p),
                        FillEdge::ArcTo { center, radius, .. } => self.add_disc(*center, *radius),
                        _ => {}
                    }
                }
            }
            Shape::BlockInsert {
                block_name,
                position,
                x_scale,
                y_scale,
                ..
            } => {
                // Include the insert point, and expand by block bounds if known
                self.add_point(*position);
                let mut add_local =
                    |x: f64, y: f64| self.add(position.x + x * x_scale, position.y + y * y_scale);
                for (shape, _, _) in blocks.get(block_name).iter().flat_map(|b| &b.shapes) {
                    match shape {
                        Shape::Line(l) => {
                            add_local(l.p0.x, l.p0.y);
                            add_local(l.p1.x, l.p1.y);
                        }
                        Shape::Circle(c) => {
                            add_local(c.center.x - c.radius, c.center.y - c.radius);
                            add_local(c.center.x + c.radius, c.center.y + c.radius);
                        }
                        _ => {} // approximate: insert point is sufficient for most cases
                    }
                }
            }
            Shape::CurvePath { .. } => {} // kurbo BezPath doesn't expose simple min/max
        }
    }
}

/// The corners of the model space's box (AutoCAD rejects the sentinel 1e20
/// values a header starts with), or `None` when it has no area.
fn model_extents(doc: &Document) -> Option<(Vector3, Vector3)> {
    let mut b = Extents {
        min: Point::new(f64::MAX, f64::MAX),
        max: Point::new(f64::MIN, f64::MIN),
    };
    for ent in &doc.entities {
        b.add_shape(&ent.shape, &doc.blocks);
    }
    (b.min.x < b.max.x && b.min.y < b.max.y).then(|| (vec3(&b.min), vec3(&b.max)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::Color;
    use kurbo::Line;

    /// Equal documents give equal bytes, though their block and linetype
    /// tables are hash maps with an order of their own.
    #[test]
    fn a_document_always_gives_the_same_bytes() {
        let doc = || {
            let mut doc = Document::new();
            doc.add_layer("A", Color::rgb(255, 0, 0));
            for i in 0..8 {
                let name = format!("block-{i}");
                let line = Line::new((0.0, 0.0), (1.0 + i as f64, 2.0));
                doc.define_block(BlockDef::new(
                    name.clone(),
                    vec![(Shape::Line(line), String::new(), None)],
                    Point::ZERO,
                    "0".to_string(),
                ));
                let id = doc.alloc_id();
                doc.entities.push(DrawEntity {
                    id,
                    layer: "A".to_string(),
                    color: None,
                    linetype: None,
                    lineweight: None,
                    transparency: 0,
                    shape: Shape::BlockInsert {
                        block_name: name,
                        position: Point::new(10.0 * i as f64, 0.0),
                        rotation: 0.0,
                        x_scale: 1.0,
                        y_scale: 1.0,
                    },
                    attrs: Default::default(),
                });
            }
            doc
        };
        let first = export_dwg_bytes(&doc()).unwrap();
        for _ in 0..4 {
            assert!(export_dwg_bytes(&doc()).unwrap() == first);
        }
    }
}
