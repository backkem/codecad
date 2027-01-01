//! How entities, parts and definitions are numbered.
//!
//! An id is a `u64`, written `e_<n>` (entity), `p_<n>` (part) or `d_<n>`
//! (definition). All three take their numbers from one scheme, so a number
//! is never both an entity and a part. Several peers edit one document at
//! the same time and give out ids without asking each other, so an id has
//! two parts:
//!
//! ```text
//! id = (tag << 32) | counter
//! ```
//!
//! - The **tag** (20 bits) says which peer made the id. Two peers never
//!   make the same id, because their tags differ. Tag 0 is the server, its
//!   scripts, files and standalone pages: their ids are the plain numbers
//!   `e_1`, `e_2`, ... A browser page that syncs takes a random tag from 1
//!   up for each document it opens ([`tag_from_client_id`]). Two pages get
//!   the same tag with a chance of about one in a million.
//! - The **counter** (32 bits) of a new id is one past the largest counter
//!   the peer has seen, whatever its tag (a Lamport clock). So something
//!   made with knowledge of another thing has the larger counter.
//!
//! The order of creation, which is also the draw order, is therefore
//! (counter, tag), **not** the plain number: see [`draw_order`]. Whoever
//! sorts by id uses that function, or peers paint in different orders.
//!
//! An id stays below 2^52, so it survives a JavaScript number and the `f64`
//! in the sync state's `meta` map.
//!
//! The tag is the state of one peer's copy of a document
//! ([`crate::Document::set_id_tag`]). It is never saved or synced; only the
//! ids made with it are. Within one copy the counter never goes back, not
//! on undo and not when a sync update rebuilds the document: a number that
//! was given out once may still be in use at another peer.

/// Bits of the counter; the tag sits above them.
const COUNTER_BITS: u32 = 32;

/// The largest tag (20 bits).
pub const MAX_TAG: u32 = (1 << 20) - 1;

/// The largest counter.
pub const MAX_COUNTER: u64 = (1 << COUNTER_BITS) - 1;

/// The id of `counter` at the peer with `tag`.
pub(crate) fn compose(tag: u32, counter: u64) -> u64 {
    (u64::from(tag) << COUNTER_BITS) | counter
}

/// The counter part of an id.
pub fn counter(id: u64) -> u64 {
    id & MAX_COUNTER
}

/// The tag part of an id: 0 for the server, scripts and files.
pub fn tag(id: u64) -> u64 {
    id >> COUNTER_BITS
}

/// The sort key that puts ids in order of creation, the same on every
/// peer. For ids of tag 0 it is the order of the plain numbers.
pub fn draw_order(id: u64) -> (u64, u64) {
    (counter(id), tag(id))
}

/// A tag for a browser page, never 0, from the page's random Yrs client id
/// (see `SyncDoc::with_random_id`).
pub fn tag_from_client_id(client_id: u64) -> u32 {
    (client_id % u64::from(MAX_TAG)) as u32 + 1
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_of_tag_zero_are_plain_numbers() {
        assert_eq!(compose(0, 1), 1);
        assert_eq!(compose(0, 900_001), 900_001);
        assert_eq!((counter(7), tag(7)), (7, 0));
    }

    #[test]
    fn the_largest_id_fits_a_javascript_number() {
        let id = compose(MAX_TAG, MAX_COUNTER);
        assert!(id < 1 << 53);
        assert_eq!(id as f64 as u64, id);
        assert_eq!(
            (counter(id), tag(id)),
            (MAX_COUNTER, u64::from(MAX_TAG)),
            "both parts come back"
        );
    }

    #[test]
    fn draw_order_goes_by_counter_first() {
        let early_page = compose(MAX_TAG, 3);
        let late_server = compose(0, 4);
        assert!(early_page > late_server);
        assert!(draw_order(early_page) < draw_order(late_server));
        assert!(draw_order(compose(1, 4)) > draw_order(late_server));
    }

    #[test]
    fn tags_from_client_ids_are_never_zero_and_fit() {
        for c in [
            0,
            1,
            100,
            u64::from(MAX_TAG) - 1,
            u64::from(MAX_TAG),
            (1 << 53) - 1,
        ] {
            let t = tag_from_client_id(c);
            assert!((1..=MAX_TAG).contains(&t), "client {c} gave tag {t}");
        }
    }
}
