//! Several peers editing one document at the same time: a server (id tag 0)
//! and browser pages (a tag of their own), each with its own `Document` and
//! `SyncDoc`, exchanging updates the way the shells do.

use cadview_core::sync::SyncDoc;
use cadview_core::{document_from_json, document_to_json, ids, Document, Shape};
use serde_json::{json, Value};

struct Peer {
    sync: SyncDoc,
    doc: Document,
}

impl Peer {
    fn server() -> Self {
        Peer {
            sync: SyncDoc::with_random_id(),
            doc: Document::new(),
        }
    }

    fn page(tag: u32) -> Self {
        let mut p = Self::server();
        p.doc.set_id_tag(tag);
        p
    }

    /// Run a call and return (result, update for the other peers).
    fn call(&mut self, method: &str, args: Value) -> (Value, Vec<u8>) {
        let (result, update) = self
            .sync
            .apply_mutation(&mut self.doc, method, &args.to_string())
            .unwrap_or_else(|e| panic!("{method}: {e}"));
        (serde_json::from_str(&result).unwrap(), update)
    }

    /// Add a line from the origin to (x, 0); returns (id, update).
    fn line(&mut self, x: f64) -> (String, Vec<u8>) {
        let (r, u) = self.call("addLine", json!({"start": [0, 0], "end": [x, 0]}));
        (r["id"].as_str().expect("an id").to_string(), u)
    }

    fn box_part(&mut self, size: f64) -> (String, Vec<u8>) {
        let (r, u) = self.call(
            "extrude",
            json!({"profile": {"min": [0, 0], "max": [size, size]}, "distance": size}),
        );
        (r["id"].as_str().expect("an id").to_string(), u)
    }

    /// An update from another peer, applied as the shells do.
    fn receive(&mut self, update: &[u8]) {
        self.sync.apply_update(update).unwrap();
        self.doc.replace_keeping_solids(self.sync.to_document());
    }

    fn entity_ids(&self) -> Vec<u64> {
        self.doc.entities.iter().map(|e| e.id.0).collect()
    }

    fn part_ids(&self) -> Vec<u64> {
        self.doc.parts.iter().map(|p| p.id.0).collect()
    }

    /// The x ends of the lines in draw order.
    fn line_ends(&self) -> Vec<f64> {
        self.doc
            .entities
            .iter()
            .filter_map(|e| match &e.shape {
                Shape::Line(l) => Some(l.p1.x),
                _ => None,
            })
            .collect()
    }
}

/// Both peers get everything the other has.
fn exchange(a: &mut Peer, b: &mut Peer) {
    let to_b = a.sync.encode_diff(&b.sync.state_vector()).unwrap();
    let to_a = b.sync.encode_diff(&a.sync.state_vector()).unwrap();
    a.receive(&to_a);
    b.receive(&to_b);
}

fn assert_converged(peers: &[&Peer]) {
    let first = peers[0];
    for p in &peers[1..] {
        assert_eq!(p.entity_ids(), first.entity_ids(), "entities in order");
        assert_eq!(p.line_ends(), first.line_ends(), "the same content");
        assert_eq!(p.part_ids(), first.part_ids(), "parts in order");
        assert_eq!(p.doc.part_defs, first.doc.part_defs);
        assert_eq!(p.sync.part_blobs(), first.sync.part_blobs());
    }
}

#[test]
fn two_peers_adding_at_once_keep_both_entities() {
    let mut server = Peer::server();
    let mut page = Peer::page(7);
    let (a, _) = server.line(10.0);
    let (b, _) = page.line(20.0);
    assert_eq!(a, "e_1", "the server's ids are plain numbers");
    assert_ne!(a, b);

    exchange(&mut server, &mut page);
    assert_converged(&[&server, &page]);
    assert_eq!(server.line_ends(), vec![10.0, 20.0], "nothing is lost");
}

#[test]
fn two_peers_adding_at_once_keep_both_parts() {
    let mut a = Peer::page(1);
    let mut b = Peer::page(2);
    a.box_part(10.0);
    b.box_part(20.0);
    exchange(&mut a, &mut b);
    assert_converged(&[&a, &b]);
    assert_eq!(a.doc.parts.len(), 2);
    assert_eq!(a.doc.part_defs.len(), 2);
    for p in &a.doc.parts {
        assert!(a.doc.part_defs.contains_key(&p.def));
    }
}

#[test]
fn three_peers_converge_whatever_the_order_of_arrival() {
    const ORDERS: [[usize; 3]; 6] = [
        [0, 1, 2],
        [0, 2, 1],
        [1, 0, 2],
        [1, 2, 0],
        [2, 0, 1],
        [2, 1, 0],
    ];
    let mut peers = [Peer::server(), Peer::page(900_000), Peer::page(3)];
    let mut lines = 0;
    for (round, order) in ORDERS.iter().enumerate() {
        // Each peer draws without knowing what the others draw: more on
        // one peer than on another, so the counters drift apart.
        let mut sent: Vec<Vec<Vec<u8>>> = Vec::new();
        for (i, p) in peers.iter_mut().enumerate() {
            let mut updates = Vec::new();
            for n in 0..=(i + round) % 3 {
                let (_, u) = p.line((round * 100 + i * 10 + n) as f64 + 1.0);
                updates.push(u);
                lines += 1;
            }
            updates.push(p.box_part((i + 1) as f64).1);
            sent.push(updates);
        }
        // Everybody's updates arrive in another order at each peer; a
        // repeated one (the server echoes them) changes nothing.
        for (i, p) in peers.iter_mut().enumerate() {
            for from in (0..3).map(|k| order[(k + i) % 3]) {
                for u in &sent[from] {
                    p.receive(u);
                }
            }
            p.receive(&sent[i][0]);
        }
        let [a, b, c] = &peers;
        assert_converged(&[a, b, c]);
        assert_eq!(a.doc.entities.len(), lines);
        assert_eq!(a.doc.parts.len(), (round + 1) * 3);
    }
    // No number names two things.
    let mut all: Vec<u64> = peers[0].entity_ids();
    all.extend(peers[0].part_ids());
    all.extend(peers[0].doc.part_defs.keys().map(|d| d.0));
    let n = all.len();
    all.sort_unstable();
    all.dedup();
    assert_eq!(all.len(), n);
    assert!(all.iter().all(|id| *id < 1 << 53));
}

#[test]
fn what_is_drawn_later_is_painted_later_on_every_peer() {
    let mut server = Peer::server();
    let mut page = Peer::page(ids::MAX_TAG);
    page.line(1.0);
    exchange(&mut server, &mut page);
    // The server's plain number is far below the page's id, but it was
    // drawn with knowledge of it: it goes on top.
    server.line(2.0);
    assert_eq!(server.line_ends(), vec![1.0, 2.0], "before the exchange");
    exchange(&mut server, &mut page);
    page.line(3.0);
    exchange(&mut server, &mut page);
    assert_converged(&[&server, &page]);
    assert_eq!(page.line_ends(), vec![1.0, 2.0, 3.0]);

    // The display list follows the same order.
    use cadview_core::render::{display_list, Camera, PathKey, SceneCache, View};
    let painted = |p: &Peer| -> Vec<PathKey> {
        let mut cache = SceneCache::new();
        cache.update(&p.doc);
        let camera = Camera::fit((0.0, -1.0, 3.0, 1.0), 300.0, 200.0);
        let view = View::new(300, 200, camera);
        display_list(&p.doc, &cache, &view)
            .items
            .iter()
            .map(|i| i.key)
            .collect()
    };
    assert_eq!(painted(&server).len(), 3);
    assert_eq!(painted(&server), painted(&page));
}

#[test]
fn a_larger_counter_from_another_peer_moves_the_next_id_on() {
    let mut a = Peer::page(5);
    let mut b = Peer::page(6);
    for x in 1..=10 {
        b.line(x as f64);
    }
    a.line(100.0);
    exchange(&mut a, &mut b);
    assert_eq!(ids::counter(a.doc.next_id()), 11);
    assert_eq!(ids::tag(a.doc.next_id()), 5, "the tag survives the rebuild");
    let (id, _) = a.line(200.0);
    assert_eq!(id, format!("e_{}", (5u64 << 32) | 11));
}

#[test]
fn ids_are_not_given_out_again_after_undo() {
    let mut a = Peer::page(5);
    let mut b = Peer::page(6);
    a.line(1.0);
    exchange(&mut a, &mut b);

    a.call("checkpoint", json!({}));
    let (undone, added) = a.line(2.0);
    b.receive(&added);
    // B moves the line while A undoes it and draws another one.
    let (_, moved) = b.call("move", json!({"target": undone, "dx": 0, "dy": 5}));
    let (r, removed) = a.call("undo", json!({}));
    assert_eq!(r["ok"], true);
    assert_eq!(a.line_ends(), vec![1.0]);
    let (again, added) = a.line(3.0);
    assert_ne!(again, undone);

    for u in [&removed, &added] {
        b.receive(u);
    }
    a.receive(&moved);
    assert_converged(&[&a, &b]);
    assert!(a.line_ends().contains(&3.0), "the new line is its own");

    // Nor after a rebuild that no longer knows the undone id.
    let mut c = Peer::page(7);
    c.line(1.0);
    c.call("checkpoint", json!({}));
    let (undone, _) = c.line(2.0);
    c.call("undo", json!({}));
    let rebuilt = c.sync.to_document();
    c.doc.replace_keeping_solids(rebuilt);
    assert_ne!(c.line(3.0).0, undone);
}

#[test]
fn redo_brings_back_the_same_id() {
    let mut a = Peer::page(5);
    a.call("checkpoint", json!({}));
    let (id, _) = a.line(1.0);
    a.call("undo", json!({}));
    a.call("redo", json!({}));
    assert_eq!(a.entity_ids(), vec![id[2..].parse::<u64>().unwrap()]);
    let (next, _) = a.line(2.0);
    assert_ne!(next, id);
}

#[test]
fn files_and_scripts_keep_plain_numbers() {
    let mut server = Peer::server();
    assert_eq!(server.line(1.0).0, "e_1");
    assert_eq!(server.line(2.0).0, "e_2");
    assert_eq!(server.box_part(3.0).0, "p_4", "definition 3, part 4");

    let text = document_to_json(&server.doc).unwrap();
    let back = document_from_json(&text).unwrap();
    assert_eq!(back.next_id(), 5);
    assert_eq!(back.id_tag(), 0);
}

#[test]
fn a_saved_document_keeps_ids_but_not_the_peers_tag() {
    let mut server = Peer::server();
    let mut page = Peer::page(9);
    page.line(1.0);
    exchange(&mut server, &mut page);
    server.line(2.0);
    exchange(&mut server, &mut page);

    let text = document_to_json(&page.doc).unwrap();
    let file: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(file["nextId"], 3, "a counter, without the tag");
    let back = document_from_json(&text).unwrap();
    assert_eq!(back.id_tag(), 0);
    assert_eq!(back.next_id(), 3);
    let order: Vec<u64> = back.entities.iter().map(|e| e.id.0).collect();
    assert_eq!(order, page.entity_ids());

    // Loading it into a page's document leaves the page its tag.
    page.doc.replace_keeping_solids(back);
    assert_eq!(page.doc.id_tag(), 9);
}

#[test]
fn a_file_with_ids_at_the_limit_is_refused() {
    let mut doc = Document::new();
    doc.set_next_id(ids::MAX_COUNTER);
    cadview_core::cad_call(&mut doc, "addLine", r#"{"start":[0,0],"end":[1,0]}"#).unwrap();
    let text = document_to_json(&doc).unwrap();
    assert!(document_from_json(&text).unwrap_err().contains("too large"));
}

#[test]
fn a_layer_change_syncs_and_survives_another_peers_edit() {
    // Between concurrent writes of one key the client id decides, so try
    // both ways round.
    for (client_a, client_b) in [(1, 2), (2, 1)] {
        let mut a = Peer::page(1);
        let mut b = Peer::page(2);
        a.sync = SyncDoc::new(client_a);
        b.sync = SyncDoc::new(client_b);
        a.call("addLayer", json!({"name": "WALLS", "color": [255, 0, 0]}));
        a.line(1.0);
        exchange(&mut a, &mut b);

        // A recolours the layer while B, who has the old one, draws.
        let (_, recoloured) = a.call("addLayer", json!({"name": "WALLS", "color": [0, 255, 0]}));
        assert!(!recoloured.is_empty(), "a layer change alone is a change");
        let (_, drawn) = b.line(2.0);
        a.receive(&drawn);
        b.receive(&recoloured);
        for p in [&a, &b] {
            let walls = p.doc.layers.iter().find(|l| l.name == "WALLS").unwrap();
            assert_eq!((walls.color.r, walls.color.g), (0, 255));
        }
    }
}

#[test]
fn replacing_a_document_by_an_empty_one_reaches_the_peers() {
    let mut a = Peer::server();
    let mut b = Peer::page(2);
    a.line(1.0);
    a.box_part(5.0);
    exchange(&mut a, &mut b);
    assert_eq!((b.doc.entities.len(), b.doc.parts.len()), (1, 1));

    let before = a.sync.state_vector();
    a.sync.populate_from_document(&Document::new());
    a.doc.replace_keeping_solids(Document::new());
    b.receive(&a.sync.encode_diff(&before).unwrap());
    for doc in [&a.sync.to_document(), &b.doc] {
        assert!(doc.entities.is_empty() && doc.layers.is_empty());
        assert!(doc.parts.is_empty() && doc.part_defs.is_empty());
    }
}

#[test]
fn a_document_of_only_a_block_or_a_linetype_is_not_empty() {
    use cadview_core::sync::is_empty_update;
    let update_of = |doc: &Document| {
        let sync = SyncDoc::with_random_id();
        sync.populate_from_document(doc);
        (sync.encode_state(), sync.to_document())
    };
    assert!(is_empty_update(&update_of(&Document::new()).0));

    let mut linetype = Document::new();
    let args = r#"{"name":"Fence","pattern":[3,1]}"#;
    cadview_core::cad_call(&mut linetype, "addLinetype", args).unwrap();
    assert!(update_of(&linetype).1.linetypes.contains_key("Fence"));

    let mut block = Document::new();
    let def = cadview_core::BlockDef::new("B".into(), Vec::new(), kurbo::Point::ZERO, "0".into());
    block.blocks.insert("B".into(), def);
    assert!(update_of(&block).1.blocks.contains_key("B"));
}

#[test]
fn random_client_ids_are_distinct_and_javascript_safe() {
    let ids: Vec<u64> = (0..50)
        .map(|_| SyncDoc::with_random_id().client_id())
        .collect();
    let distinct: std::collections::HashSet<u64> = ids.iter().copied().collect();
    assert_eq!(distinct.len(), ids.len());
    assert!(ids.iter().all(|id| *id < 1 << 53));
}
