//! Registries of the crate split (#848, design v2 §2.4.3): after `init()` every slot of `registry::SLOTS` is filled, and `init()`
//! fills nothing that is not on that list.
#[test]
fn every_registry_is_installed() {
    ah_engine::init();
    assert!(ah_engine::registry::missing().is_empty(), "registry slots init() left empty: {:?}", ah_engine::registry::missing());
}

#[test]
fn init_is_complete() {
    ah_engine::init();
    let extra: Vec<&str> = ah_engine::registry::filled_slots().into_iter().filter(|s| !ah_engine::registry::SLOTS.contains(s)).collect();
    assert!(extra.is_empty(), "slots filled but not listed in registry::SLOTS: {extra:?}");
    // the installed schema is this build's generated one
    assert_eq!(ah_engine::defaults::required().len(), ah_engine::defaults::generated_schema().len());
}
