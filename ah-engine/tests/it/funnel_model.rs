//! The funnel reads the model from the newest assistant entry of the transcript tail. The reader is a registry slot filled by the script
//! host, a layer above `ah-store`, so the test lives with the facade (#848): it needs the real slot.
#![allow(clippy::unwrap_used, clippy::expect_used)] // a test crate: a panic is the failure report
use ah_engine::funnel::ctx;
use serde_json::json;

#[test]
fn the_model_is_read_from_the_newest_assistant_entry_of_the_transcript_tail() {
    ah_engine::init(); // the transcript reader is a registry slot
    let dir = crate::common::testtmp::path(format!("ah-funnel-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let tp = dir.join("t.jsonl");
    std::fs::write(
        &tp,
        "{\"type\":\"assistant\",\"message\":{\"model\":\"claude-haiku-4\"}}\n{\"type\":\"user\",\"message\":{}}\n{\"type\":\"assistant\",\"message\":{\"model\":\"claude-opus-4-8\"}}\n",
    )
    .unwrap();
    let p = json!({"transcript_path": tp.to_string_lossy()});
    assert_eq!(ctx("s-fm-tail", &p, "ph1").model, "opus");
    ah_engine::discard::harmless(std::fs::remove_dir_all(&dir)); // keep: cleanup of a private scratch directory
}
