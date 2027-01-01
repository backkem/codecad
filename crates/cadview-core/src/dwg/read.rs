//! A DWG as a [`Document`].

use std::collections::HashMap;

use acadrust::entities::{self as ae, EntityType};
use acadrust::types::line_weight::LineWeight;
use acadrust::types::Vector3;
use acadrust::CadDocument;
use anyhow::{Context, Result};
use kurbo::{Circle, Line, Point};

use crate::attrs::Attrs;
use crate::document::{BlockDef, Document, DrawEntity, Layer};
use crate::tessellate::catmull_rom_to_bezpath;
use crate::types::{Color, FillEdge, LinetypeDef, LwVertex, Shape};
use crate::{flatten_fill_edges, geo};

use super::color;
use super::read_hatch::hatch_shapes;
use super::xdata::{entity_attrs, entity_transparency, XdataApps};

pub fn load_dwg(path: &str) -> Result<Document> {
    let mut reader =
        acadrust::DwgReader::from_file(path).with_context(|| format!("opening {path}"))?;
    let cad = reader.read().with_context(|| format!("parsing {path}"))?;
    Ok(build_document(&cad))
}

pub fn load_dwg_bytes(data: &[u8]) -> Result<Document> {
    let cursor = std::io::Cursor::new(data.to_vec());
    let mut reader = acadrust::DwgReader::from_stream(cursor);
    let cad = reader.read().context("parsing DWG from bytes")?;
    Ok(build_document(&cad))
}

/// The model space's block record.
const MODEL_SPACE: &str = "*Model_Space";

fn build_document(cad: &CadDocument) -> Document {
    let mut doc = Document::new();
    doc.layers = cad.layers.iter().map(read_layer).collect();
    // Merged with the standard ones from Document::new.
    doc.linetypes.extend(read_linetypes(cad));

    let apps = XdataApps::of(cad);
    let mut geometry: Vec<RawEntity> = Vec::new();
    let mut inserts: Vec<RawEntity> = Vec::new();
    for ent in cad.entities() {
        let records = RawEntity::all_of(ent, &apps);
        match ent {
            EntityType::Insert(_) | EntityType::Dimension(_) => inserts.extend(records),
            _ => geometry.extend(records),
        }
    }

    // Geometry belongs to the block record that owns it: model space, or a
    // block definition.
    let block_names: HashMap<acadrust::Handle, &str> = cad
        .block_records
        .iter()
        .map(|br| (br.handle, br.name.as_str()))
        .collect();
    let owner_name = |raw: &RawEntity| block_names.get(&raw.owner).copied();
    for raw in geometry {
        match owner_name(&raw) {
            Some(MODEL_SPACE) => raw.add_to(&mut doc),
            Some(name) if is_drawn_block(name) => raw.add_to_block(name, &mut doc.blocks),
            _ => {}
        }
    }
    for (name, block) in doc.blocks.iter_mut() {
        if is_dimension_block(name) {
            remove_text_backgrounds(block);
        }
    }

    // Block inserts stay references (not flattened), in model space and in
    // other blocks. Only those of a block that draws something are kept: it
    // has geometry, or an insert of a block that does.
    let (in_model, mut in_blocks): (Vec<RawEntity>, Vec<RawEntity>) = inserts
        .into_iter()
        .partition(|raw| owner_name(raw) == Some(MODEL_SPACE));
    in_blocks.retain(|raw| owner_name(raw).is_some_and(is_drawn_block));
    loop {
        let (known, rest): (Vec<RawEntity>, Vec<RawEntity>) = in_blocks
            .into_iter()
            .partition(|raw| raw.inserts_one_of(&doc.blocks));
        if known.is_empty() {
            break;
        }
        for raw in known {
            if let Some(name) = owner_name(&raw) {
                raw.add_to_block(name, &mut doc.blocks);
            }
        }
        in_blocks = rest;
    }
    for raw in in_model {
        if raw.inserts_one_of(&doc.blocks) {
            raw.add_to(&mut doc);
        }
    }
    doc
}

/// A block whose contents are read: a named one, or the anonymous block
/// (`*D…`) that holds a dimension's drawn geometry.
fn is_drawn_block(name: &str) -> bool {
    !name.starts_with('*') || is_dimension_block(name)
}

fn is_dimension_block(name: &str) -> bool {
    name.starts_with("*D")
}

/// Remove the fills a dimension puts behind its own text. They stand for
/// blank paper, which a fill cannot express: drawn, they would be boxes in
/// the dimension's colour that hide the text.
fn remove_text_backgrounds(block: &mut BlockDef) {
    let texts: Vec<Point> = block
        .shapes
        .iter()
        .filter_map(|(shape, _, _)| match shape {
            Shape::Text { position, .. } | Shape::MText { position, .. } => Some(*position),
            _ => None,
        })
        .collect();
    let is_background = |shape: &Shape| match shape {
        Shape::SolidFill { boundary, .. } => {
            let polygon = flatten_fill_edges(boundary, 1.0);
            texts.iter().any(|t| geo::point_in_polygon(*t, &polygon))
        }
        _ => false,
    };
    let keep: Vec<bool> = block
        .shapes
        .iter()
        .map(|(shape, _, _)| !is_background(shape))
        .collect();
    // `shape_attrs` runs parallel to `shapes`.
    let mut kept = keep.iter();
    block.shapes.retain(|_| *kept.next().unwrap_or(&true));
    let mut kept = keep.iter();
    block.shape_attrs.retain(|_| *kept.next().unwrap_or(&true));
}

fn read_layer(layer: &acadrust::tables::Layer) -> Layer {
    let linetype =
        if layer.line_type.is_empty() || layer.line_type.eq_ignore_ascii_case("Continuous") {
            "Continuous".to_string()
        } else {
            layer.line_type.clone()
        };
    let lineweight = lineweight_mm(layer.line_weight).unwrap_or(DEFAULT_LINEWEIGHT);
    Layer {
        name: layer.name.clone(),
        color: color::from_dwg(&layer.color).unwrap_or(Color::WHITE),
        linetype,
        lineweight,
        visible: true,
    }
}

/// The lineweight "Default" stands for, in mm (AutoCAD's LWDEFAULT).
const DEFAULT_LINEWEIGHT: f64 = 0.25;

/// A DWG lineweight in mm. `None` for ByLayer and ByBlock (the entity
/// inherits its layer's lineweight).
fn lineweight_mm(weight: LineWeight) -> Option<f64> {
    match weight {
        LineWeight::ByLayer | LineWeight::ByBlock => None,
        LineWeight::Default => Some(DEFAULT_LINEWEIGHT),
        LineWeight::Value(v) => Some(v as f64 / 100.0),
    }
}

/// The linetype table: element lengths as dash, gap, dash, ...
fn read_linetypes(cad: &CadDocument) -> impl Iterator<Item = (String, LinetypeDef)> + '_ {
    cad.line_types.iter().map(|lt| {
        let pattern: Vec<f64> = lt
            .elements
            .iter()
            .map(|e| e.length.abs()) // positive=dash, negative=gap, zero=dot
            .map(|v| if v == 0.0 { 0.1 } else { v }) // dots -> tiny dash
            .collect();
        let def = LinetypeDef {
            name: lt.name.clone(),
            description: lt.description.clone(),
            pattern,
        };
        (lt.name.clone(), def)
    })
}

/// A DWG entity's linetype. `None` for ByLayer, ByBlock and Continuous
/// (inherited from the layer).
fn linetype_name(linetype: &str) -> Option<String> {
    let inherited = ["", "ByLayer", "ByBlock", "Continuous"];
    (!inherited.iter().any(|n| linetype.eq_ignore_ascii_case(n))).then(|| linetype.to_string())
}

/// One shape read from a DWG entity, before it goes to model space or to
/// the block that owns it.
struct RawEntity {
    owner: acadrust::Handle,
    layer: String,
    color: Option<Color>,
    linetype: Option<String>,
    lineweight: Option<f64>,
    transparency: u8,
    attrs: Attrs,
    shape: Shape,
}

impl RawEntity {
    /// What one DWG entity becomes: nothing, one shape or (a hatch) several,
    /// each with the entity's own layer, colour and attributes.
    fn all_of(ent: &EntityType, apps: &XdataApps) -> Vec<RawEntity> {
        let shapes = read_shapes(ent);
        if shapes.is_empty() {
            return Vec::new();
        }
        let common = ent.common();
        // Only curves are drawn with a linetype.
        let linetype = match ent {
            EntityType::Line(_)
            | EntityType::Arc(_)
            | EntityType::Circle(_)
            | EntityType::LwPolyline(_)
            | EntityType::Ellipse(_)
            | EntityType::Spline(_) => linetype_name(&common.linetype),
            _ => None,
        };
        let attrs = entity_attrs(common, apps);
        shapes
            .into_iter()
            .map(|shape| RawEntity {
                owner: common.owner_handle,
                layer: common.layer.clone(),
                color: color::from_dwg(&common.color),
                linetype: linetype.clone(),
                lineweight: lineweight_mm(common.line_weight),
                transparency: entity_transparency(common, apps),
                attrs: attrs.clone(),
                shape,
            })
            .collect()
    }

    /// Whether this is an insert of one of `blocks`.
    fn inserts_one_of(&self, blocks: &HashMap<String, BlockDef>) -> bool {
        matches!(&self.shape, Shape::BlockInsert { block_name, .. }
            if blocks.contains_key(block_name))
    }

    /// Add it to the document's entities.
    fn add_to(self, doc: &mut Document) {
        let id = doc.alloc_id();
        doc.entities.push(DrawEntity {
            id,
            layer: self.layer,
            color: self.color,
            linetype: self.linetype,
            lineweight: self.lineweight,
            transparency: self.transparency,
            shape: self.shape,
            attrs: self.attrs,
        });
    }

    /// Add it to the definition of block `name`, made when this is the
    /// block's first shape. A definition's shapes have a layer and a colour
    /// but no linetype, lineweight or transparency of their own.
    fn add_to_block(self, name: &str, blocks: &mut HashMap<String, BlockDef>) {
        let block = blocks.entry(name.to_string()).or_insert_with(|| {
            BlockDef::new(name.to_string(), Vec::new(), Point::ZERO, "0".to_string())
        });
        block.shapes.push((self.shape, self.layer, self.color));
        block.shape_attrs.push(self.attrs);
    }
}

/// The shapes of a DWG entity; empty for a kind that is not drawn.
fn read_shapes(ent: &EntityType) -> Vec<Shape> {
    let shape = match ent {
        EntityType::Line(line) => {
            Some(Shape::Line(Line::new(point(&line.start), point(&line.end))))
        }
        EntityType::Arc(arc) => Some(Shape::Arc {
            center: point(&arc.center),
            radius: arc.radius,
            start_angle: arc.start_angle,
            end_angle: arc.end_angle,
        }),
        EntityType::Circle(circle) => Some(Shape::Circle(Circle::new(
            point(&circle.center),
            circle.radius,
        ))),
        EntityType::LwPolyline(lwp) => Some(read_lwpolyline(lwp)),
        EntityType::Ellipse(ell) => Some(Shape::Ellipse {
            center: point(&ell.center),
            major_axis: (ell.major_axis.x, ell.major_axis.y),
            minor_ratio: ell.minor_axis_ratio,
            start_param: ell.start_parameter,
            end_param: ell.end_parameter,
        }),
        EntityType::Spline(spl) => Some(read_spline(spl)),
        EntityType::Hatch(hatch) => return hatch_shapes(hatch),
        EntityType::MText(mt) => read_mtext(mt),
        EntityType::Solid(sol) => read_solid(sol),
        EntityType::Text(txt) => (!txt.value.is_empty()).then(|| Shape::Text {
            text: txt.value.clone(),
            position: point(&txt.insertion_point),
            height: txt.height,
            rotation: txt.rotation,
        }),
        EntityType::Dimension(dim) => read_dimension(dim),
        EntityType::Insert(ins) => Some(Shape::BlockInsert {
            block_name: ins.block_name.clone(),
            position: point(&ins.insert_point),
            rotation: ins.rotation,
            x_scale: ins.x_scale(),
            y_scale: ins.y_scale(),
        }),
        _ => None,
    };
    shape.into_iter().collect()
}

fn point(v: &Vector3) -> Point {
    Point::new(v.x, v.y)
}

fn read_lwpolyline(lwp: &ae::LwPolyline) -> Shape {
    let at = |v: &ae::LwVertex| Point::new(v.location.x, v.location.y);
    if lwp.vertices.iter().any(|v| v.bulge.abs() > 1e-10) {
        Shape::LwPolyline {
            vertices: lwp
                .vertices
                .iter()
                .map(|v| LwVertex {
                    point: at(v),
                    bulge: v.bulge,
                })
                .collect(),
            closed: lwp.is_closed,
        }
    } else {
        Shape::Polyline {
            points: lwp.vertices.iter().map(at).collect(),
            closed: lwp.is_closed,
        }
    }
}

fn read_spline(spl: &ae::Spline) -> Shape {
    let closed = spl.flags.closed;
    let control_points: Vec<Point> = spl.control_points.iter().map(point).collect();
    if !control_points.is_empty() && spl.knots.len() > control_points.len() {
        return Shape::Spline {
            degree: spl.degree,
            knots: spl.knots.clone(),
            control_points,
            closed,
        };
    }
    // Fit points only: convert to smooth CurvePath via Catmull-Rom
    let points: Vec<Point> = spl.fit_points.iter().map(point).collect();
    if points.len() >= 2 {
        Shape::CurvePath {
            path: catmull_rom_to_bezpath(&points, closed),
            closed,
        }
    } else {
        Shape::Polyline { points, closed }
    }
}

fn read_mtext(mt: &ae::MText) -> Option<Shape> {
    let plain_text = mtext::parse(&mt.value).plain_text();
    (!plain_text.is_empty()).then(|| Shape::MText {
        text: mt.value.clone(),
        plain_text,
        position: point(&mt.insertion_point),
        height: mt.height,
        rotation: mt.rotation,
    })
}

/// SOLID: Z-ordered corners 1, 2, 4, 3; 3 == 4 for triangles.
fn read_solid(sol: &ae::Solid) -> Option<Shape> {
    let first = point(&sol.first_corner);
    let mut pts = vec![
        first,
        point(&sol.second_corner),
        point(&sol.fourth_corner),
        point(&sol.third_corner),
    ];
    pts.dedup_by(|a, b| geo::distance(*a, *b) < 1e-12);
    if pts.len() > 1 && geo::distance(pts[0], *pts.last().unwrap_or(&first)) < 1e-12 {
        pts.pop();
    }
    (pts.len() >= 3).then(|| Shape::SolidFill {
        boundary: pts.into_iter().map(FillEdge::LineTo).collect(),
        holes: Vec::new(),
    })
}

/// Dimensions reference anonymous blocks (*D1, *D2, ...) containing their
/// rendered geometry. Treat as insert at origin.
fn read_dimension(dim: &ae::Dimension) -> Option<Shape> {
    let block_name = dim.base().block_name.clone();
    (!block_name.is_empty()).then_some(Shape::BlockInsert {
        block_name,
        position: Point::ZERO,
        rotation: 0.0,
        x_scale: 1.0,
        y_scale: 1.0,
    })
}
