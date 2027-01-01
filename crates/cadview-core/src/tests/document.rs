//! The document model: entities, transforms, trims, layers, bounds.

use crate::*;
use kurbo::Point;

#[test]
fn empty_document() {
    let doc = Document::new();
    assert_eq!(doc.entities.len(), 0);
    assert!(doc.bounds().is_none());
}

#[test]
fn add_and_remove_line() {
    let mut doc = Document::new();
    let id = doc.add_line(Point::new(0.0, 0.0), Point::new(5.0, 0.0), "TEST", None);
    assert_eq!(doc.entities.len(), 1);
    assert_eq!(doc.entity(id).unwrap().id, id);

    let removed = doc.remove_entity(id);
    assert!(removed.is_some());
    assert_eq!(doc.entities.len(), 0);
}

#[test]
fn entity_ids_are_unique() {
    let mut doc = Document::new();
    let id1 = doc.add_line(Point::new(0.0, 0.0), Point::new(1.0, 0.0), "0", None);
    let id2 = doc.add_line(Point::new(0.0, 0.0), Point::new(0.0, 1.0), "0", None);
    let id3 = doc.add_circle(Point::new(0.0, 0.0), 1.0, "0", None);
    assert_ne!(id1, id2);
    assert_ne!(id2, id3);
}

#[test]
fn move_entity() {
    let mut doc = Document::new();
    let id = doc.add_line(Point::new(0.0, 0.0), Point::new(5.0, 0.0), "0", None);
    assert!(doc.move_entity(id, 10.0, 20.0));
    let ent = doc.entity(id).unwrap();
    if let Shape::Line(l) = &ent.shape {
        assert!((l.p0.x - 10.0).abs() < 1e-10);
        assert!((l.p0.y - 20.0).abs() < 1e-10);
        assert!((l.p1.x - 15.0).abs() < 1e-10);
        assert!((l.p1.y - 20.0).abs() < 1e-10);
    } else {
        panic!("expected line");
    }
}

#[test]
fn copy_entity() {
    let mut doc = Document::new();
    let id = doc.add_line(Point::new(0.0, 0.0), Point::new(5.0, 0.0), "0", None);
    let new_id = doc.copy_entity(id, 10.0, 20.0).unwrap();
    assert_ne!(id, new_id);
    if let Shape::Line(l) = &doc.entity(id).unwrap().shape {
        assert!((l.p0.x).abs() < 1e-10);
    } else {
        panic!("expected line");
    }
    if let Shape::Line(l) = &doc.entity(new_id).unwrap().shape {
        assert!((l.p0.x - 10.0).abs() < 1e-10);
        assert!((l.p0.y - 20.0).abs() < 1e-10);
        assert!((l.p1.x - 15.0).abs() < 1e-10);
    } else {
        panic!("expected line");
    }
    assert_eq!(doc.entities.len(), 2);
}

#[test]
fn rotate_entity() {
    let mut doc = Document::new();
    let id = doc.add_line(Point::new(1.0, 0.0), Point::new(2.0, 0.0), "0", None);
    assert!(doc.rotate_entity(id, Point::new(0.0, 0.0), 90.0));
    if let Shape::Line(l) = &doc.entity(id).unwrap().shape {
        assert!((l.p0.x).abs() < 1e-10);
        assert!((l.p0.y - 1.0).abs() < 1e-10);
        assert!((l.p1.x).abs() < 1e-10);
        assert!((l.p1.y - 2.0).abs() < 1e-10);
    } else {
        panic!("expected line");
    }
}

#[test]
fn mirror_entity_x_axis() {
    let mut doc = Document::new();
    let id = doc.add_line(Point::new(1.0, 2.0), Point::new(3.0, 4.0), "0", None);
    assert!(doc.mirror_entity(id, Point::new(0.0, 0.0), Point::new(1.0, 0.0)));
    if let Shape::Line(l) = &doc.entity(id).unwrap().shape {
        assert!((l.p0.x - 1.0).abs() < 1e-10);
        assert!((l.p0.y + 2.0).abs() < 1e-10);
        assert!((l.p1.x - 3.0).abs() < 1e-10);
        assert!((l.p1.y + 4.0).abs() < 1e-10);
    } else {
        panic!("expected line");
    }
}

#[test]
fn mirror_entity_vertical() {
    let mut doc = Document::new();
    let id = doc.add_line(Point::new(1.0, 0.0), Point::new(3.0, 0.0), "0", None);
    assert!(doc.mirror_entity(id, Point::new(5.0, 0.0), Point::new(5.0, 1.0)));
    if let Shape::Line(l) = &doc.entity(id).unwrap().shape {
        assert!((l.p0.x - 9.0).abs() < 1e-10);
        assert!((l.p0.y).abs() < 1e-10);
        assert!((l.p1.x - 7.0).abs() < 1e-10);
    } else {
        panic!("expected line");
    }
}

#[test]
fn bounds_update() {
    let mut doc = Document::new();
    doc.add_line(Point::new(0.0, 0.0), Point::new(10.0, 5.0), "0", None);
    doc.add_circle(Point::new(20.0, 20.0), 3.0, "0", None);
    let (x0, y0, x1, y1) = doc.bounds().unwrap();
    assert!((x0 - 0.0).abs() < 1e-10);
    assert!((y0 - 0.0).abs() < 1e-10);
    assert!((x1 - 23.0).abs() < 1e-10);
    assert!((y1 - 23.0).abs() < 1e-10);
}

#[test]
fn add_polyline() {
    let mut doc = Document::new();
    let id = doc.add_polyline(
        vec![
            Point::new(0.0, 0.0),
            Point::new(5.0, 0.0),
            Point::new(5.0, 3.0),
        ],
        true,
        "S_WALL",
        None,
    );
    let ent = doc.entity(id).unwrap();
    if let Shape::Polyline { points, closed } = &ent.shape {
        assert_eq!(points.len(), 3);
        assert!(*closed);
    } else {
        panic!("expected polyline");
    }
}

#[test]
fn ensure_layer_creates_once() {
    let mut doc = Document::new();
    doc.ensure_layer("TEST");
    doc.ensure_layer("TEST");
    assert_eq!(doc.layers.iter().filter(|l| l.name == "TEST").count(), 1);
}

#[test]
fn trim_line_keep_start() {
    let mut doc = Document::new();
    let id = doc.add_line(Point::new(0.0, 0.0), Point::new(100.0, 0.0), "0", None);
    let new_id = doc.trim_entity(id, Point::new(60.0, 0.0), "start").unwrap();
    assert!(doc.entity(id).is_none());
    let ent = doc.entity(new_id).unwrap();
    if let Shape::Line(l) = &ent.shape {
        assert!((l.p0.x - 0.0).abs() < 1e-6);
        assert!((l.p1.x - 60.0).abs() < 1e-6);
    } else {
        panic!("expected line");
    }
}

#[test]
fn trim_line_keep_end() {
    let mut doc = Document::new();
    let id = doc.add_line(Point::new(0.0, 0.0), Point::new(100.0, 0.0), "0", None);
    let new_id = doc.trim_entity(id, Point::new(40.0, 0.0), "end").unwrap();
    let ent = doc.entity(new_id).unwrap();
    if let Shape::Line(l) = &ent.shape {
        assert!((l.p0.x - 40.0).abs() < 1e-6);
        assert!((l.p1.x - 100.0).abs() < 1e-6);
    } else {
        panic!("expected line");
    }
}

#[test]
fn trim_arc_keep_from() {
    let mut doc = Document::new();
    let id = doc.add_arc(
        Point::new(0.0, 0.0),
        50.0,
        0.0_f64.to_radians(),
        90.0_f64.to_radians(),
        "0",
        None,
    );
    let cut = Point::new(
        50.0 * 45.0_f64.to_radians().cos(),
        50.0 * 45.0_f64.to_radians().sin(),
    );
    let new_id = doc.trim_entity(id, cut, "from").unwrap();
    let ent = doc.entity(new_id).unwrap();
    if let Shape::Arc {
        start_angle,
        end_angle,
        ..
    } = &ent.shape
    {
        assert!((start_angle.to_degrees() - 0.0).abs() < 1.0);
        assert!((end_angle.to_degrees() - 45.0).abs() < 1.0);
    } else {
        panic!("expected arc");
    }
}

#[test]
fn trim_arc_keep_to() {
    let mut doc = Document::new();
    let id = doc.add_arc(
        Point::new(0.0, 0.0),
        50.0,
        0.0_f64.to_radians(),
        90.0_f64.to_radians(),
        "0",
        None,
    );
    let cut = Point::new(
        50.0 * 45.0_f64.to_radians().cos(),
        50.0 * 45.0_f64.to_radians().sin(),
    );
    let new_id = doc.trim_entity(id, cut, "to").unwrap();
    let ent = doc.entity(new_id).unwrap();
    if let Shape::Arc {
        start_angle,
        end_angle,
        ..
    } = &ent.shape
    {
        assert!((start_angle.to_degrees() - 45.0).abs() < 1.0);
        assert!((end_angle.to_degrees() - 90.0).abs() < 1.0);
    } else {
        panic!("expected arc");
    }
}
