//! The [`Document`]: entities, layers, blocks, linetypes and solid parts,
//! with undo, and its JSON and byte forms.

use crate::attrs::Attrs;
use crate::geo;
use crate::ids;
use crate::solid::{DefId, Part, PartDef, SolidEnv};
use crate::tessellate::mirror_affine;
use crate::types::*;
use kurbo::{Affine, Circle, Line, Point};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::f64::consts::PI;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DrawEntity {
    pub id: EntityId,
    pub layer: String,
    /// None = inherit from layer (ByLayer).
    pub color: Option<Color>,
    /// None = inherit from layer (ByLayer). References linetype table by name.
    pub linetype: Option<String>,
    /// None = inherit from layer (ByLayer). Millimeters.
    pub lineweight: Option<f64>,
    /// 0 = opaque (default). 1-255 = increasingly transparent. Entity-only.
    pub transparency: u8,
    pub shape: Shape,
    /// Free-form attributes the script sets; the core stores them and never
    /// interprets them (see `attrs.rs`). Last field, so blobs written before
    /// it existed still decode (see [`entity_from_bytes`]).
    #[serde(default)]
    pub attrs: Attrs,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Layer {
    pub name: String,
    pub color: Color,
    /// References linetype table by name. Default "Continuous".
    pub linetype: String,
    /// Default stroke width in mm. Default 0.25.
    pub lineweight: f64,
    pub visible: bool,
}

// ── Document ───────────────────────────────────────────────────────────

/// A block definition: reusable collection of shapes at local origin.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BlockDef {
    pub name: String,
    pub shapes: Vec<(Shape, String, Option<Color>)>, // (shape, layer, color override)
    pub insert_point: Point,
    pub default_layer: String,
    /// Attributes of the definition itself (see `attrs.rs`).
    #[serde(default)]
    pub attrs: Attrs,
    /// Attributes of each shape: `shape_attrs[i]` belongs to `shapes[i]`.
    /// May be shorter than `shapes` (the rest have none). A parallel list,
    /// so the `shapes` tuples used across the renderers stay as they are.
    #[serde(default)]
    pub shape_attrs: Vec<Attrs>,
}

impl BlockDef {
    /// A definition without attributes.
    pub fn new(
        name: String,
        shapes: Vec<(Shape, String, Option<Color>)>,
        insert_point: Point,
        default_layer: String,
    ) -> Self {
        Self {
            name,
            shapes,
            insert_point,
            default_layer,
            attrs: Attrs::new(),
            shape_attrs: Vec::new(),
        }
    }

    /// The attributes of shape `i` (empty when it has none).
    pub fn shape_attrs(&self, i: usize) -> &Attrs {
        static EMPTY: Attrs = Attrs::new();
        self.shape_attrs.get(i).unwrap_or(&EMPTY)
    }
}

/// Serialize a BlockDef to bincode bytes.
pub fn block_to_bytes(block: &BlockDef) -> Vec<u8> {
    bincode::serialize(block).expect("bincode serialize failed")
}

/// Deserialize a BlockDef from bincode bytes. Blobs written before block
/// attributes existed decode too, with no attributes.
pub fn block_from_bytes(data: &[u8]) -> Option<BlockDef> {
    bincode::deserialize(data).ok().or_else(|| {
        #[derive(Deserialize)]
        struct Legacy {
            name: String,
            shapes: Vec<(Shape, String, Option<Color>)>,
            insert_point: Point,
            default_layer: String,
        }
        let l: Legacy = bincode::deserialize(data).ok()?;
        Some(BlockDef::new(
            l.name,
            l.shapes,
            l.insert_point,
            l.default_layer,
        ))
    })
}

#[derive(Debug, Clone)]
struct Snapshot {
    layers: Vec<Layer>,
    entities: Vec<DrawEntity>,
    blocks: HashMap<String, BlockDef>,
    linetypes: HashMap<String, LinetypeDef>,
    part_defs: BTreeMap<DefId, PartDef>,
    parts: Vec<Part>,
}

#[derive(Debug, Clone)]
pub struct Document {
    pub layers: Vec<Layer>,
    pub entities: Vec<DrawEntity>,
    pub blocks: HashMap<String, BlockDef>,
    pub linetypes: HashMap<String, LinetypeDef>,
    /// Solid part definitions (feature trees, shape only), by id.
    pub part_defs: BTreeMap<DefId, PartDef>,
    /// Placed parts in draw order (`ids::draw_order`); several may share one
    /// definition.
    pub parts: Vec<Part>,
    /// The evaluator a shell supplies for part geometry (`solid::eval`).
    /// Shell state: never synced, serialized or undone.
    pub solids: SolidEnv,
    /// Decoded images that render options name (a texture's path as the
    /// script gave it), loaded by the shell ([`Document::add_image`]). A
    /// cache like `solids`: never synced, serialized or undone; a bake
    /// carries the ones its options use.
    pub images: BTreeMap<String, std::sync::Arc<crate::texture::Image>>,
    /// This peer's part of the ids it gives out, and the counter of the
    /// next one (see `ids`).
    id_tag: u32,
    next_counter: u64,
    undo_stack: Vec<Snapshot>,
    redo_stack: Vec<Snapshot>,
}

/// Standard linetypes pre-populated in every new document.
pub(crate) fn standard_linetypes() -> HashMap<String, LinetypeDef> {
    let mut m = HashMap::new();
    let add = |m: &mut HashMap<String, LinetypeDef>, name: &str, desc: &str, pat: Vec<f64>| {
        m.insert(
            name.to_string(),
            LinetypeDef {
                name: name.to_string(),
                description: desc.to_string(),
                pattern: pat,
            },
        );
    };
    add(&mut m, "Continuous", "Solid line", vec![]);
    add(&mut m, "Dashed", "__ __ __ __", vec![5.0, 2.5]);
    add(&mut m, "Center", "____ _ ____ _", vec![12.0, 3.0, 3.0, 3.0]);
    add(&mut m, "Hidden", "_ _ _ _ _ _", vec![4.0, 2.0]);
    add(
        &mut m,
        "Phantom",
        "_____ _ _ _____",
        vec![12.0, 3.0, 3.0, 3.0, 3.0, 3.0],
    );
    add(&mut m, "Dot", ". . . . . .", vec![0.5, 2.5]);
    m
}

impl Document {
    /// Empty document with standard linetypes.
    pub fn new() -> Self {
        Self {
            layers: Vec::new(),
            entities: Vec::new(),
            blocks: HashMap::new(),
            linetypes: standard_linetypes(),
            part_defs: BTreeMap::new(),
            parts: Vec::new(),
            solids: SolidEnv::none(),
            images: BTreeMap::new(),
            id_tag: 0,
            next_counter: 1,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
        }
    }

    /// Save current state to undo stack. Call before any mutation.
    pub fn checkpoint(&mut self) {
        let snap = self.snapshot();
        self.undo_stack.push(snap);
        self.redo_stack.clear();
        // Cap at 50 snapshots
        if self.undo_stack.len() > 50 {
            self.undo_stack.remove(0);
        }
    }

    fn snapshot(&self) -> Snapshot {
        Snapshot {
            layers: self.layers.clone(),
            entities: self.entities.clone(),
            blocks: self.blocks.clone(),
            linetypes: self.linetypes.clone(),
            part_defs: self.part_defs.clone(),
            parts: self.parts.clone(),
        }
    }

    fn restore(&mut self, snap: Snapshot) {
        self.layers = snap.layers;
        self.entities = snap.entities;
        self.blocks = snap.blocks;
        self.linetypes = snap.linetypes;
        self.part_defs = snap.part_defs;
        self.parts = snap.parts;
        // The id counter stays where it is: an id given out since the
        // snapshot may already be in use at another peer.
    }

    pub fn undo_depth(&self) -> usize {
        self.undo_stack.len()
    }

    pub fn undo(&mut self) -> bool {
        if let Some(snap) = self.undo_stack.pop() {
            let now = self.snapshot();
            self.redo_stack.push(now);
            self.restore(snap);
            true
        } else {
            false
        }
    }

    pub fn redo(&mut self) -> bool {
        if let Some(snap) = self.redo_stack.pop() {
            let now = self.snapshot();
            self.undo_stack.push(now);
            self.restore(snap);
            true
        } else {
            false
        }
    }

    /// Replace everything the document holds with `other`'s content, keeping
    /// this document's solid environment (shell state) and its identity as a
    /// peer: the id tag, and an id counter that never goes back (see `ids`).
    /// For loads that build a fresh document (JSON, DWG, a rebuild from
    /// sync).
    pub fn replace_keeping_solids(&mut self, other: Document) {
        let solids = std::mem::take(&mut self.solids);
        let images = std::mem::take(&mut self.images);
        let (id_tag, next_counter) = (self.id_tag, self.next_counter);
        *self = other;
        self.solids = solids;
        self.images.extend(images);
        self.id_tag = id_tag;
        self.next_counter = self.next_counter.max(next_counter);
    }

    /// Decode an image file's bytes and keep it under `name` (the path a
    /// render option names it by). Returns its size.
    pub fn add_image(&mut self, name: &str, bytes: &[u8]) -> Result<(u32, u32), String> {
        let img =
            crate::texture::decode_image(bytes).map_err(|e| format!("image '{name}': {e}"))?;
        let size = (img.width, img.height);
        self.images
            .insert(name.to_string(), std::sync::Arc::new(img));
        Ok(size)
    }

    /// The largest id counter in use by an entity, a part or a definition,
    /// over all peers' tags (0 when there is none).
    pub fn max_used_counter(&self) -> u64 {
        let entities = self.entities.iter().map(|e| e.id.0);
        let parts = self.parts.iter().map(|p| p.id.0);
        let defs = self.part_defs.keys().map(|d| d.0);
        entities
            .chain(parts)
            .chain(defs)
            .map(ids::counter)
            .max()
            .unwrap_or(0)
    }

    /// Put entities and parts in draw order, the same on every peer.
    pub(crate) fn sort_in_draw_order(&mut self) {
        self.entities.sort_by_key(|e| ids::draw_order(e.id.0));
        self.parts.sort_by_key(|p| ids::draw_order(p.id.0));
    }

    pub fn part(&self, id: EntityId) -> Option<&Part> {
        self.parts.iter().find(|p| p.id == id)
    }

    pub fn part_mut(&mut self, id: EntityId) -> Option<&mut Part> {
        self.parts.iter_mut().find(|p| p.id == id)
    }

    /// A new definition id from the shared id counter.
    pub(crate) fn alloc_def_id(&mut self) -> DefId {
        DefId(self.alloc_id().0)
    }

    /// The tag of the ids this copy gives out (see `ids`). 0, the default,
    /// is for the server, scripts and files; a page that syncs sets its own.
    pub fn set_id_tag(&mut self, tag: u32) {
        assert!(tag <= ids::MAX_TAG, "id tag {tag} is out of range");
        self.id_tag = tag;
    }

    pub fn id_tag(&self) -> u32 {
        self.id_tag
    }

    /// Continue numbering at the counter of `id` (used when restoring from
    /// external state). The tag stays this copy's own.
    pub fn set_next_id(&mut self, id: u64) {
        self.next_counter = ids::counter(id);
    }

    /// The id the next new entity, part or definition gets.
    pub fn next_id(&self) -> u64 {
        ids::compose(self.id_tag, self.next_counter)
    }

    pub(crate) fn alloc_id(&mut self) -> EntityId {
        assert!(
            self.next_counter <= ids::MAX_COUNTER,
            "the document has run out of ids"
        );
        let id = EntityId(self.next_id());
        self.next_counter += 1;
        id
    }

    // ── Queries ────────────────────────────────────────────────────

    pub fn bounds(&self) -> Option<(f64, f64, f64, f64)> {
        let mut min_x = f64::MAX;
        let mut min_y = f64::MAX;
        let mut max_x = f64::MIN;
        let mut max_y = f64::MIN;

        for ent in &self.entities {
            let bb = ent.shape.bbox();
            min_x = min_x.min(bb.0);
            min_y = min_y.min(bb.1);
            max_x = max_x.max(bb.2);
            max_y = max_y.max(bb.3);
        }

        if min_x <= max_x {
            Some((min_x, min_y, max_x, max_y))
        } else {
            None
        }
    }

    pub fn entity(&self, id: EntityId) -> Option<&DrawEntity> {
        self.entities.iter().find(|e| e.id == id)
    }

    pub fn entity_mut(&mut self, id: EntityId) -> Option<&mut DrawEntity> {
        self.entities.iter_mut().find(|e| e.id == id)
    }

    // ── Mutations ──────────────────────────────────────────────────

    pub fn add_line(
        &mut self,
        p0: Point,
        p1: Point,
        layer: &str,
        color: Option<Color>,
    ) -> EntityId {
        let id = self.alloc_id();
        self.entities.push(DrawEntity {
            attrs: Default::default(),
            id,
            layer: layer.to_string(),
            color,
            linetype: None,
            lineweight: None,
            transparency: 0,
            shape: Shape::Line(Line::new(p0, p1)),
        });
        id
    }

    pub fn add_circle(
        &mut self,
        center: Point,
        radius: f64,
        layer: &str,
        color: Option<Color>,
    ) -> EntityId {
        let id = self.alloc_id();
        self.entities.push(DrawEntity {
            attrs: Default::default(),
            id,
            layer: layer.to_string(),
            color,
            linetype: None,
            lineweight: None,
            transparency: 0,
            shape: Shape::Circle(Circle::new(center, radius)),
        });
        id
    }

    pub fn add_arc(
        &mut self,
        center: Point,
        radius: f64,
        start_angle: f64,
        end_angle: f64,
        layer: &str,
        color: Option<Color>,
    ) -> EntityId {
        let id = self.alloc_id();
        self.entities.push(DrawEntity {
            attrs: Default::default(),
            id,
            layer: layer.to_string(),
            color,
            linetype: None,
            lineweight: None,
            transparency: 0,
            shape: Shape::Arc {
                center,
                radius,
                start_angle,
                end_angle,
            },
        });
        id
    }

    pub fn add_polyline(
        &mut self,
        points: Vec<Point>,
        closed: bool,
        layer: &str,
        color: Option<Color>,
    ) -> EntityId {
        let id = self.alloc_id();
        self.entities.push(DrawEntity {
            attrs: Default::default(),
            id,
            layer: layer.to_string(),
            color,
            linetype: None,
            lineweight: None,
            transparency: 0,
            shape: Shape::Polyline { points, closed },
        });
        id
    }

    pub fn remove_entity(&mut self, id: EntityId) -> Option<DrawEntity> {
        if let Some(pos) = self.entities.iter().position(|e| e.id == id) {
            Some(self.entities.remove(pos))
        } else {
            None
        }
    }

    pub fn move_entity(&mut self, id: EntityId, dx: f64, dy: f64) -> bool {
        let Some(ent) = self.entity_mut(id) else {
            return false;
        };
        let xform = Affine::translate((dx, dy));
        ent.shape = ent.shape.transformed(xform);
        true
    }

    /// Copy an entity, offset by (dx, dy). Returns the new entity's ID.
    pub fn copy_entity(&mut self, id: EntityId, dx: f64, dy: f64) -> Option<EntityId> {
        let ent = self.entity(id)?.clone();
        let xform = Affine::translate((dx, dy));
        let new_id = self.alloc_id();
        self.entities.push(DrawEntity {
            attrs: ent.attrs,
            id: new_id,
            layer: ent.layer,
            color: ent.color,
            linetype: ent.linetype,
            lineweight: ent.lineweight,
            transparency: ent.transparency,
            shape: ent.shape.transformed(xform),
        });
        Some(new_id)
    }

    /// Rotate an entity around `center` by `angle_deg` degrees (CCW).
    pub fn rotate_entity(&mut self, id: EntityId, center: Point, angle_deg: f64) -> bool {
        let Some(ent) = self.entity_mut(id) else {
            return false;
        };
        let angle_rad = angle_deg * PI / 180.0;
        let xform = Affine::translate((center.x, center.y))
            * Affine::rotate(angle_rad)
            * Affine::translate((-center.x, -center.y));
        ent.shape = ent.shape.transformed(xform);
        true
    }

    /// Mirror an entity across the line from `p1` to `p2`. Mutates in place.
    pub fn mirror_entity(&mut self, id: EntityId, p1: Point, p2: Point) -> bool {
        let Some(ent) = self.entity_mut(id) else {
            return false;
        };
        let xform = mirror_affine(p1, p2);
        ent.shape = ent.shape.transformed(xform);
        true
    }

    /// Trim an entity at cut_point.
    ///
    /// `keep` controls which side survives:
    /// - `"start"` / `"from"`: keep the segment from entity start to cut_point
    /// - `"end"` / `"to"`:     keep the segment from cut_point to entity end
    ///
    /// For lines: "start" keeps p0..cut, "end" keeps cut..p1.
    /// For arcs: "from" keeps from_angle..cut_angle, "to" keeps cut_angle..to_angle.
    ///
    /// Removes the original entity and creates a new shortened one.
    /// Returns the new entity ID, or None if the entity can't be trimmed.
    pub fn trim_entity(&mut self, id: EntityId, cut_point: Point, keep: &str) -> Option<EntityId> {
        let ent = self.entity(id)?;
        let layer = ent.layer.clone();
        let color = ent.color;
        let linetype = ent.linetype.clone();
        let lineweight = ent.lineweight;
        let transparency = ent.transparency;
        let attrs = ent.attrs.clone();
        let keep_start = matches!(keep, "start" | "from");

        match &ent.shape {
            Shape::Line(line) => {
                let p0 = line.p0;
                let p1 = line.p1;
                let cut = geo::project_onto(cut_point, p0, p1);
                let (new_start, new_end) = if keep_start { (p0, cut) } else { (cut, p1) };
                if geo::distance(new_start, new_end) < 1e-6 {
                    return None;
                }
                self.remove_entity(id);
                let new_id = self.add_line(new_start, new_end, &layer, color);
                if let Some(ent) = self.entity_mut(new_id) {
                    ent.linetype = linetype;
                    ent.lineweight = lineweight;
                    ent.transparency = transparency;
                    ent.attrs = attrs.clone();
                }
                Some(new_id)
            }
            Shape::Arc {
                center,
                radius,
                start_angle,
                end_angle,
                ..
            } => {
                let center = *center;
                let radius = *radius;
                let start_angle = *start_angle;
                let end_angle = *end_angle;

                let cut_ang = (cut_point.y - center.y).atan2(cut_point.x - center.x);

                // Normalize cut angle into the arc's sweep
                let mut cut_rel = cut_ang - start_angle;
                while cut_rel < 0.0 {
                    cut_rel += 2.0 * PI;
                }
                while cut_rel >= 2.0 * PI {
                    cut_rel -= 2.0 * PI;
                }

                let mut sweep = end_angle - start_angle;
                while sweep <= 0.0 {
                    sweep += 2.0 * PI;
                }

                let cut_rel = cut_rel.min(sweep);

                let (new_start, new_end) = if keep_start {
                    (start_angle, start_angle + cut_rel)
                } else {
                    (start_angle + cut_rel, start_angle + sweep)
                };

                let new_sweep = new_end - new_start;
                if new_sweep.abs() < 1e-6 {
                    return None;
                }

                self.remove_entity(id);
                let new_id = self.add_arc(center, radius, new_start, new_end, &layer, color);
                if let Some(ent) = self.entity_mut(new_id) {
                    ent.linetype = linetype;
                    ent.lineweight = lineweight;
                    ent.transparency = transparency;
                    ent.attrs = attrs;
                }
                Some(new_id)
            }
            _ => None,
        }
    }

    pub fn add_layer(&mut self, name: &str, color: Color) {
        self.add_layer_full(name, color, "Continuous", 0.25);
    }

    pub fn add_layer_full(&mut self, name: &str, color: Color, linetype: &str, lineweight: f64) {
        if let Some(layer) = self.layers.iter_mut().find(|l| l.name == name) {
            layer.color = color;
            layer.linetype = linetype.to_string();
            layer.lineweight = lineweight;
        } else {
            self.layers.push(Layer {
                name: name.to_string(),
                color,
                linetype: linetype.to_string(),
                lineweight,
                visible: true,
            });
        }
    }

    /// Ensure a layer exists, creating it with defaults if missing.
    pub fn ensure_layer(&mut self, name: &str) {
        if !self.layers.iter().any(|l| l.name == name) {
            self.add_layer(name, Color::WHITE);
        }
    }

    /// Get a layer's color. Returns white if layer doesn't exist.
    pub fn layer_color(&self, name: &str) -> Color {
        self.layers
            .iter()
            .find(|l| l.name == name)
            .map_or(Color::WHITE, |l| l.color)
    }

    pub fn layer_linetype(&self, name: &str) -> &str {
        self.layers
            .iter()
            .find(|l| l.name == name)
            .map_or("Continuous", |l| l.linetype.as_str())
    }

    pub fn layer_lineweight(&self, name: &str) -> f64 {
        self.layers
            .iter()
            .find(|l| l.name == name)
            .map_or(0.25, |l| l.lineweight)
    }

    // ── Style resolution (ByLayer) ────────────────────────────────

    pub fn resolve_color(&self, ent: &DrawEntity) -> Color {
        ent.color.unwrap_or_else(|| self.layer_color(&ent.layer))
    }

    pub fn resolve_linetype_pattern(&self, ent: &DrawEntity) -> Option<&[f64]> {
        let name = ent
            .linetype
            .as_deref()
            .unwrap_or_else(|| self.layer_linetype(&ent.layer));
        self.linetypes
            .get(name)
            .map(|lt| lt.pattern.as_slice())
            .filter(|p| !p.is_empty())
    }

    pub fn resolve_lineweight(&self, ent: &DrawEntity) -> f64 {
        ent.lineweight
            .unwrap_or_else(|| self.layer_lineweight(&ent.layer))
    }

    // ── Blocks ─────────────────────────────────────────────────────

    pub fn define_block(&mut self, def: BlockDef) {
        self.blocks.insert(def.name.clone(), def);
    }

    /// Place a block instance. Creates a BlockInsert reference entity;
    /// the renderer expands it from the block definition at draw time.
    /// Returns a single-element vec with the BlockInsert entity ID.
    pub fn place_block(
        &mut self,
        block_name: &str,
        position: Point,
        rotation_deg: f64,
        layer_override: Option<&str>,
    ) -> Vec<EntityId> {
        self.place_block_scaled(block_name, position, rotation_deg, 1.0, 1.0, layer_override)
    }

    pub fn place_block_scaled(
        &mut self,
        block_name: &str,
        position: Point,
        rotation_deg: f64,
        x_scale: f64,
        y_scale: f64,
        layer_override: Option<&str>,
    ) -> Vec<EntityId> {
        let def = match self.blocks.get(block_name) {
            Some(d) => d.clone(),
            None => return Vec::new(),
        };

        let place_layer = layer_override.unwrap_or(&def.default_layer).to_string();

        self.ensure_layer(&place_layer);
        let insert_id = self.alloc_id();
        self.entities.push(DrawEntity {
            attrs: Default::default(),
            id: insert_id,
            layer: place_layer,
            color: None, // ByLayer
            linetype: None,
            lineweight: None,
            transparency: 0,
            shape: Shape::BlockInsert {
                block_name: block_name.to_string(),
                position,
                rotation: rotation_deg.to_radians(),
                x_scale,
                y_scale,
            },
        });

        vec![insert_id]
    }
}

impl Default for Document {
    fn default() -> Self {
        Self::new()
    }
}

// ── JSON serialization ─────────────────────────────────────────────────

/// Serializable entity for the JS API.
#[derive(Serialize, Deserialize)]
pub struct EntityJson {
    pub id: String,
    #[serde(rename = "type")]
    pub entity_type: String,
    pub layer: String,
    pub color: [u8; 3],
    pub bounds: BoundsJson,
    // Type-specific fields (flattened)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub start: Option<[f64; 2]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub end: Option<[f64; 2]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub center: Option<[f64; 2]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub radius: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub points: Option<Vec<[f64; 2]>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub closed: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub to: Option<f64>,
    // Block insert fields
    #[serde(skip_serializing_if = "Option::is_none")]
    pub block_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rotation: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub children: Option<Vec<String>>,
    // Text/MText top-level fields
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub height: Option<f64>,
    /// Abstract boundary edges for SolidFill / CurvePath segments.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub edges: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub linetype: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lineweight: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub transparency: Option<u8>,
    /// The entity's attributes; left out when it has none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub attrs: Option<serde_json::Value>,
    /// For a child of a block insert (`entities({expand: true})`,
    /// `children()`): its index in the block definition.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub child: Option<usize>,
}

#[derive(Serialize, Deserialize)]
pub struct BoundsJson {
    pub min: [f64; 2],
    pub max: [f64; 2],
}

impl DrawEntity {
    pub fn to_json(&self, doc: &Document) -> EntityJson {
        let resolved = doc.resolve_color(self);
        let bb = self.shape.bbox();
        let mut ej = EntityJson {
            id: format!("e_{}", self.id.0),
            entity_type: String::new(),
            layer: self.layer.clone(),
            color: [resolved.r, resolved.g, resolved.b],
            bounds: BoundsJson {
                min: [bb.0, bb.1],
                max: [bb.2, bb.3],
            },
            start: None,
            end: None,
            center: None,
            radius: None,
            points: None,
            closed: None,
            from: None,
            to: None,
            block_name: None,
            rotation: None,
            children: None,
            text: None,
            height: None,
            edges: None,
            linetype: self.linetype.clone(),
            lineweight: self.lineweight,
            transparency: if self.transparency > 0 {
                Some(self.transparency)
            } else {
                None
            },
            attrs: if self.attrs.is_empty() {
                None
            } else {
                Some(crate::attrs::to_json(&self.attrs))
            },
            child: None,
        };
        match &self.shape {
            Shape::Line(l) => {
                ej.entity_type = "line".into();
                ej.start = Some([l.p0.x, l.p0.y]);
                ej.end = Some([l.p1.x, l.p1.y]);
            }
            Shape::Circle(c) => {
                ej.entity_type = "circle".into();
                ej.center = Some([c.center.x, c.center.y]);
                ej.radius = Some(c.radius);
            }
            Shape::Arc {
                center,
                radius,
                start_angle,
                end_angle,
            } => {
                ej.entity_type = "arc".into();
                ej.center = Some([center.x, center.y]);
                ej.radius = Some(*radius);
                ej.from = Some(start_angle.to_degrees());
                ej.to = Some(end_angle.to_degrees());
                ej.start = Some([
                    center.x + radius * start_angle.cos(),
                    center.y + radius * start_angle.sin(),
                ]);
                ej.end = Some([
                    center.x + radius * end_angle.cos(),
                    center.y + radius * end_angle.sin(),
                ]);
            }
            Shape::Polyline { points, closed } => {
                ej.entity_type = "polyline".into();
                ej.points = Some(points.iter().map(|p| [p.x, p.y]).collect());
                ej.closed = Some(*closed);
            }
            Shape::LwPolyline { vertices, closed } => {
                ej.entity_type = "lwpolyline".into();
                ej.closed = Some(*closed);
                ej.edges = Some(serde_json::json!(vertices
                    .iter()
                    .map(|v| {
                        serde_json::json!({"x": v.point.x, "y": v.point.y, "bulge": v.bulge})
                    })
                    .collect::<Vec<_>>()));
            }
            Shape::SolidFill { boundary, holes } => {
                ej.entity_type = "solid_fill".into();
                ej.closed = Some(true);
                let edge_to_json = |e: &FillEdge| -> serde_json::Value {
                    match e {
                        FillEdge::LineTo(p) => {
                            serde_json::json!({"type": "line", "to": [p.x, p.y]})
                        }
                        FillEdge::ArcTo {
                            center,
                            radius,
                            start_angle,
                            end_angle,
                        } => {
                            serde_json::json!({
                                "type": "arc",
                                "center": [center.x, center.y],
                                "radius": radius,
                                "from": start_angle.to_degrees(),
                                "to": end_angle.to_degrees(),
                            })
                        }
                        FillEdge::EllipseArcTo {
                            center,
                            major_axis,
                            minor_ratio,
                            start_param,
                            end_param,
                        } => {
                            serde_json::json!({"type": "ellipse_arc", "center": [center.x, center.y], "major_axis": [major_axis.0, major_axis.1], "minor_ratio": minor_ratio, "start": start_param, "end": end_param})
                        }
                        FillEdge::SplineTo {
                            degree,
                            knots,
                            control_points,
                        } => {
                            serde_json::json!({"type": "spline", "degree": degree, "knots": knots, "points": control_points.iter().map(|p| [p.x, p.y]).collect::<Vec<_>>()})
                        }
                        FillEdge::PolylineTo(pts) => {
                            serde_json::json!({"type": "polyline", "points": pts.iter().map(|p| [p.x, p.y]).collect::<Vec<_>>()})
                        }
                    }
                };
                let boundary_json: Vec<_> = boundary.iter().map(&edge_to_json).collect();
                let holes_json: Vec<Vec<_>> = holes
                    .iter()
                    .map(|h| h.iter().map(&edge_to_json).collect())
                    .collect();
                ej.edges = Some(serde_json::json!({
                    "boundary": boundary_json,
                    "holes": holes_json,
                }));
            }
            Shape::CurvePath { path, closed } => {
                ej.entity_type = "curve_path".into();
                ej.closed = Some(*closed);
                // Serialize BezPath as abstract path commands
                let cmds: Vec<serde_json::Value> = path.iter().map(|el| match el {
                    kurbo::PathEl::MoveTo(p) => serde_json::json!({"type": "M", "to": [p.x, p.y]}),
                    kurbo::PathEl::LineTo(p) => serde_json::json!({"type": "L", "to": [p.x, p.y]}),
                    kurbo::PathEl::QuadTo(c, p) => serde_json::json!({"type": "Q", "ctrl": [c.x, c.y], "to": [p.x, p.y]}),
                    kurbo::PathEl::CurveTo(c1, c2, p) => serde_json::json!({"type": "C", "ctrl1": [c1.x, c1.y], "ctrl2": [c2.x, c2.y], "to": [p.x, p.y]}),
                    kurbo::PathEl::ClosePath => serde_json::json!({"type": "Z"}),
                }).collect();
                ej.edges = Some(serde_json::json!(cmds));
            }
            Shape::Ellipse {
                center,
                major_axis,
                minor_ratio,
                start_param,
                end_param,
            } => {
                ej.entity_type = "ellipse".into();
                ej.center = Some([center.x, center.y]);
                ej.edges = Some(serde_json::json!({
                    "major_axis": [major_axis.0, major_axis.1],
                    "minor_ratio": minor_ratio,
                    "start": start_param,
                    "end": end_param,
                }));
            }
            Shape::Spline {
                degree,
                knots,
                control_points,
                closed,
            } => {
                ej.entity_type = "spline".into();
                ej.closed = Some(*closed);
                ej.points = Some(control_points.iter().map(|p| [p.x, p.y]).collect());
                ej.edges = Some(serde_json::json!({
                    "degree": degree,
                    "knots": knots,
                }));
            }
            Shape::BlockInsert {
                block_name,
                position,
                rotation,
                ..
            } => {
                ej.entity_type = "block_insert".into();
                ej.block_name = Some(block_name.clone());
                ej.center = Some([position.x, position.y]);
                ej.rotation = Some(*rotation);
            }
            Shape::Text {
                text,
                position,
                height,
                rotation,
            } => {
                ej.entity_type = "text".into();
                ej.start = Some([position.x, position.y]);
                ej.text = Some(text.clone());
                ej.height = Some(*height);
                ej.rotation = Some(rotation.to_degrees());
                ej.edges = Some(serde_json::json!({
                    "text": text, "height": height, "rotation": rotation.to_degrees(),
                }));
            }
            Shape::MText {
                plain_text,
                position,
                height,
                rotation,
                ..
            } => {
                ej.entity_type = "mtext".into();
                ej.start = Some([position.x, position.y]);
                ej.text = Some(plain_text.clone());
                ej.height = Some(*height);
                ej.rotation = Some(rotation.to_degrees());
                ej.edges = Some(serde_json::json!({
                    "text": plain_text, "height": height, "rotation": rotation.to_degrees(),
                }));
            }
        }
        ej
    }
}

// ── Render expansion ──────────────────────────────────────────────────
//
// Flattens BlockInsert and Text/MText entities into renderable shapes.
// Both renderers (Vello and egui) need this; keeping it in core avoids
// duplicating the affine math and text-to-path conversion.

/// Convert a single Text or MText entity into CurvePath entities.
fn text_to_curve_entities(
    id: EntityId,
    layer: &str,
    color: Option<Color>,
    text_str: &str,
    position: Point,
    height: f64,
    rotation: f64,
) -> Vec<DrawEntity> {
    let paths = if rotation.abs() > 1e-6 {
        crate::text::text_to_paths_rotated(text_str, position.x, position.y, height, rotation)
    } else {
        crate::text::text_to_paths(text_str, position.x, position.y, height)
    };
    // One entity per text string (all glyph contours in one BezPath).
    // Both renderers draw every subpath of a CurvePath, and keeping the
    // string together means screen-space LOD culls/fades it as a whole,
    // so small glyphs (".", ":", ",") don't vanish while the rest of
    // the label is still legible.
    let mut combined = kurbo::BezPath::new();
    let mut all_closed = true;
    for path in &paths {
        for subpath in crate::geo::split_subpaths(path) {
            if subpath.elements().is_empty() {
                continue;
            }
            all_closed &= matches!(subpath.elements().last(), Some(kurbo::PathEl::ClosePath));
            combined.extend(subpath.elements().iter().copied());
        }
    }
    if combined.elements().is_empty() {
        return Vec::new();
    }
    vec![DrawEntity {
        attrs: Default::default(),
        id,
        layer: layer.to_string(),
        color,
        linetype: None,
        lineweight: None,
        transparency: 0,
        shape: Shape::CurvePath {
            path: combined,
            closed: all_closed,
        },
    }]
}

/// One shape of a block definition, placed in world space by an insert.
pub(crate) struct PlacedShape {
    pub shape: Shape,
    pub layer: String,
    pub color: Color,
    /// `color` is its layer's: neither the shape nor an insert sets one.
    pub by_layer: bool,
    /// The definition's attributes, then the shape's, then the insert's
    /// (a later one wins on equal keys).
    pub attrs: Attrs,
}

/// The shapes of the block that `insert` (a `BlockInsert` entity) refers
/// to, transformed to world space (translate, rotate, scale, insert-point
/// offset) with layer and colour resolved: a shape keeps its own layer and
/// its own non-white colour, otherwise it takes the insert's layer and
/// colour, and failing that the layer's colour. An insert inside the block
/// is replaced by its own block's shapes, to any depth. Empty for any other
/// entity and for an unknown block. Shared by the screen and PDF paths and
/// by selections.
pub(crate) fn placed_block_shapes(doc: &Document, insert: &DrawEntity) -> Vec<PlacedShape> {
    let mut placed = Vec::new();
    place_block(doc, insert, Affine::IDENTITY, &mut Vec::new(), &mut placed);
    placed
}

/// [`placed_block_shapes`] of an insert whose own coordinates `outer` takes
/// to world space. The transforms are composed rather than applied to the
/// nested insert, which could not hold a skew or a reflection. `open` names
/// the blocks being placed: one that contains itself ends there.
fn place_block<'a>(
    doc: &'a Document,
    insert: &DrawEntity,
    outer: Affine,
    open: &mut Vec<&'a str>,
    placed: &mut Vec<PlacedShape>,
) {
    let Shape::BlockInsert {
        block_name,
        position,
        rotation,
        x_scale,
        y_scale,
    } = &insert.shape
    else {
        return;
    };
    let Some((name, def)) = doc.blocks.get_key_value(block_name) else {
        return;
    };
    if open.contains(&name.as_str()) {
        return;
    }
    open.push(name);
    let xform = outer
        * Affine::translate((position.x, position.y))
        * Affine::rotate(*rotation)
        * Affine::scale_non_uniform(*x_scale, *y_scale)
        * Affine::translate((-def.insert_point.x, -def.insert_point.y));
    for (i, (shape, shape_layer, shape_color)) in def.shapes.iter().enumerate() {
        let layer = if shape_layer.is_empty() {
            &insert.layer
        } else {
            shape_layer
        };
        let color = shape_color.filter(|c| *c != Color::WHITE).or(insert.color);
        let attrs = crate::attrs::layered(&[&def.attrs, def.shape_attrs(i), &insert.attrs]);
        if matches!(shape, Shape::BlockInsert { .. }) {
            let nested = DrawEntity {
                id: insert.id,
                layer: layer.clone(),
                color,
                linetype: None,
                lineweight: None,
                transparency: 0,
                shape: shape.clone(),
                attrs,
            };
            place_block(doc, &nested, xform, open, placed);
        } else {
            placed.push(PlacedShape {
                shape: shape.transformed(xform),
                layer: layer.clone(),
                color: color.unwrap_or_else(|| doc.layer_color(layer)),
                by_layer: color.is_none(),
                attrs,
            });
        }
    }
    open.pop();
}

/// Expand a Document's entities for rendering. Returns a list of synthetic
/// DrawEntity values that replace BlockInsert, Text, and MText:
///
/// - BlockInsert: each shape in the block definition is transformed to
///   world coordinates (see [`placed_block_shapes`]).
/// - Text / MText: converted to CurvePath glyph outlines.
/// - Text / MText inside blocks: handled in a second pass after block
///   expansion so that block-internal labels become renderable curves.
///
/// Each returned entity carries the id of the document entity it came from,
/// so several may share one id.
///
/// The caller should render `doc.entities` (filtering out BlockInsert /
/// Text / MText) plus the returned expanded list.
pub fn expand_for_render(doc: &Document) -> Vec<DrawEntity> {
    let mut expanded = Vec::new();

    for ent in &doc.entities {
        match &ent.shape {
            Shape::BlockInsert { .. } => {
                for placed in placed_block_shapes(doc, ent) {
                    expanded.push(DrawEntity {
                        attrs: Default::default(),
                        id: ent.id,
                        layer: placed.layer,
                        // Expanded entities are detached from layers, so
                        // they carry a concrete colour.
                        color: Some(placed.color),
                        linetype: None,
                        lineweight: None,
                        transparency: 0,
                        shape: placed.shape,
                    });
                }
            }
            Shape::Text {
                text,
                position,
                height,
                rotation,
            } => {
                expanded.extend(text_to_curve_entities(
                    ent.id, &ent.layer, ent.color, text, *position, *height, *rotation,
                ));
            }
            Shape::MText {
                plain_text,
                position,
                height,
                rotation,
                ..
            } => {
                expanded.extend(text_to_curve_entities(
                    ent.id, &ent.layer, ent.color, plain_text, *position, *height, *rotation,
                ));
            }
            _ => {}
        }
    }

    // Second pass: Text/MText from inside blocks become CurvePaths
    let mut text_curves = Vec::new();
    for ent in expanded.iter() {
        match &ent.shape {
            Shape::Text {
                text,
                position,
                height,
                rotation,
            } => {
                text_curves.extend(text_to_curve_entities(
                    ent.id, &ent.layer, ent.color, text, *position, *height, *rotation,
                ));
            }
            Shape::MText {
                plain_text,
                position,
                height,
                rotation,
                ..
            } => {
                text_curves.extend(text_to_curve_entities(
                    ent.id, &ent.layer, ent.color, plain_text, *position, *height, *rotation,
                ));
            }
            _ => {}
        }
    }
    expanded.retain(|e| !matches!(&e.shape, Shape::Text { .. } | Shape::MText { .. }));
    expanded.extend(text_curves);
    expanded
}

// ── Lossless JSON (saveJson / loadJson) ────────────────────────────────

/// The format tag of a document saved by [`document_to_json`].
pub const DOCUMENT_FORMAT: &str = "codecad-document";

/// The document file: everything a [`Document`] holds except undo history.
#[derive(Serialize, Deserialize)]
struct DocumentFile {
    format: String,
    version: u32,
    #[serde(rename = "nextId")]
    next_id: u64,
    layers: Vec<Layer>,
    linetypes: std::collections::BTreeMap<String, LinetypeDef>,
    blocks: std::collections::BTreeMap<String, BlockDef>,
    entities: Vec<DrawEntity>,
    /// Solid part definitions; absent in files from before parts.
    #[serde(default, rename = "partDefs")]
    part_defs: Vec<PartDef>,
    /// Placed parts; absent in files from before parts.
    #[serde(default)]
    parts: Vec<Part>,
}

/// The whole document as JSON: layers, linetypes, blocks and entities with
/// their attributes, ids and ByLayer styles, and solid part definitions and
/// parts, exactly as stored. Numbers
/// round-trip bit for bit. The lossless format; DWG drops what it cannot
/// hold (see `dwg_attr_losses`).
pub fn document_to_json(doc: &Document) -> Result<String, String> {
    let file = DocumentFile {
        format: DOCUMENT_FORMAT.to_string(),
        version: 1,
        // The counter alone: the tag is this copy's, not the file's.
        next_id: doc.next_counter,
        layers: doc.layers.clone(),
        linetypes: doc.linetypes.clone().into_iter().collect(),
        blocks: doc.blocks.clone().into_iter().collect(),
        entities: doc.entities.clone(),
        part_defs: doc.part_defs.values().cloned().collect(),
        parts: doc.parts.clone(),
    };
    serde_json::to_string(&file).map_err(|e| format!("saveJson: {e}"))
}

/// A document from [`document_to_json`] text. Files written before entities
/// had attributes load with none.
pub fn document_from_json(text: &str) -> Result<Document, String> {
    let file: DocumentFile =
        serde_json::from_str(text).map_err(|e| format!("loadJson: not a document file: {e}"))?;
    if file.format != DOCUMENT_FORMAT {
        return Err(format!(
            "loadJson: format is '{}', expected '{DOCUMENT_FORMAT}'",
            file.format
        ));
    }
    if file.version != 1 {
        return Err(format!(
            "loadJson: version {} is newer than this program reads (1)",
            file.version
        ));
    }
    let mut doc = Document::new();
    doc.layers = file.layers;
    doc.linetypes = file.linetypes.into_iter().collect();
    doc.blocks = file.blocks.into_iter().collect();
    doc.entities = file.entities;
    doc.part_defs = file.part_defs.into_iter().map(|d| (d.id, d)).collect();
    doc.parts = file.parts;
    doc.sort_in_draw_order();
    if let Some(p) = doc
        .parts
        .iter()
        .find(|p| !doc.part_defs.contains_key(&p.def))
    {
        return Err(format!(
            "loadJson: part {} uses definition {}, which the file does not hold",
            crate::solid::part::part_key(p.id),
            crate::solid::part::def_key(p.def)
        ));
    }
    doc.next_counter = ids::counter(file.next_id).max(doc.max_used_counter() + 1);
    if doc.next_counter > ids::MAX_COUNTER {
        return Err("loadJson: the file's ids are too large to continue from".into());
    }
    Ok(doc)
}

// ── Bincode serialization (for Yrs sync) ──────────────────────────────

/// Serialize a DrawEntity to bincode bytes. Lossless, compact.
pub fn entity_to_bytes(ent: &DrawEntity) -> Vec<u8> {
    bincode::serialize(ent).expect("bincode serialize failed")
}

/// Deserialize a DrawEntity from bincode bytes. Blobs written before
/// attributes existed decode too, with no attributes.
pub fn entity_from_bytes(data: &[u8]) -> Option<DrawEntity> {
    bincode::deserialize(data).ok().or_else(|| {
        #[derive(Deserialize)]
        struct Legacy {
            id: EntityId,
            layer: String,
            color: Option<Color>,
            linetype: Option<String>,
            lineweight: Option<f64>,
            transparency: u8,
            shape: Shape,
        }
        let l: Legacy = bincode::deserialize(data).ok()?;
        Some(DrawEntity {
            id: l.id,
            layer: l.layer,
            color: l.color,
            linetype: l.linetype,
            lineweight: l.lineweight,
            transparency: l.transparency,
            shape: l.shape,
            attrs: Attrs::new(),
        })
    })
}

/// Serialize a Layer to bincode bytes.
pub fn layer_to_bytes(layer: &Layer) -> Vec<u8> {
    bincode::serialize(layer).expect("bincode serialize failed")
}

/// Deserialize a Layer from bincode bytes.
pub fn layer_from_bytes(data: &[u8]) -> Option<Layer> {
    bincode::deserialize(data).ok()
}

pub fn linetype_to_bytes(lt: &LinetypeDef) -> Vec<u8> {
    bincode::serialize(lt).expect("bincode serialize failed")
}

pub fn linetype_from_bytes(data: &[u8]) -> Option<LinetypeDef> {
    bincode::deserialize(data).ok()
}
