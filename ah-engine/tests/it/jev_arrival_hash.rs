//! The jev arrival writer and the mesh summary reader hash a message alike (the writer is the jev layer, the reader the facade's mesh layer).
#![allow(clippy::unwrap_used, clippy::expect_used)] // a test crate: a panic is the failure report

use ah_engine::jev::arrival::hash_message;
use ah_engine::meshw::summary::jev_hash;

#[test]
fn the_writer_and_the_reader_hash_alike() {
    let q = "can you review the diff?";
    assert_eq!(hash_message(q), jev_hash(q));
}
