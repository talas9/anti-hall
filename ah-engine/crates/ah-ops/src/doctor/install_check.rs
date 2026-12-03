//! Scoped release verification used as the install gate. No machine-health or network checks run here.
use super::Doc;
use crate::defaults;
use crate::migrate::Ctx;
use std::collections::BTreeSet;
use std::path::Path;

fn inventory(doc: &mut Doc, root: &Path) {
    let inventory = crate::release_inventory::read(root).and_then(|expected| crate::release_inventory::scan(root).map(|actual| (expected, actual)));
    let (expected, actual) = match inventory {
        Ok((expected, actual)) => (expected.into_iter().collect::<BTreeSet<_>>(), actual.into_iter().collect::<BTreeSet<_>>()),
        Err(error) => {
            doc.bad(defaults::render("doctor_msg.install_inventory_bad", &[("root", &root.display()), ("why", &error)]));
            return;
        }
    };
    for path in expected.difference(&actual) {
        doc.bad(defaults::render("doctor_msg.install_missing", &[("path", &root.join(path).display())]));
    }
    let extra: Vec<_> =
        actual.difference(&expected).filter(|path| !defaults::list("updater.owner_paths").iter().any(|owned| Path::new(path).starts_with(owned))).collect();
    for path in &extra {
        doc.bad(defaults::render("doctor_msg.install_extra", &[("path", &root.join(path).display())]));
    }
    if expected.is_subset(&actual) && extra.is_empty() {
        doc.ok(defaults::render("doctor_msg.install_inventory_ok", &[("count", &expected.len())]));
    }
}

pub(super) fn run(doc: &mut Doc, ctx: &Ctx, root: Option<&Path>) {
    doc.head(defaults::text("doctor_msg.head_install_scope"));
    let Some(root) = root else {
        doc.bad(defaults::text("doctor_msg.no_plugin_root").to_string());
        return;
    };
    inventory(doc, root);
    match defaults::load_from(root, None, None) {
        Ok(_) => doc.ok(defaults::text("doctor_msg.install_defaults_ok").to_string()),
        Err(error) => doc.bad(defaults::render("doctor_msg.install_defaults_bad", &[("why", &error)])),
    }
    super::hooks_section(doc, root);
    super::detect::stale_lib_overrides_section(doc, ctx);
    for (name, result) in crate::script::install_check(&ctx.home) {
        match result {
            Ok(()) => doc.ok(defaults::render("doctor_msg.install_script_ok", &[("name", &name)])),
            Err(error) => doc.bad(defaults::render("doctor_msg.install_script_bad", &[("name", &name), ("why", &error)])),
        }
    }
}
