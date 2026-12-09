//! The auto-rotate line of the doctor (T-321): the switch state and the newest ledger entry. Read-only.
use super::Doc;
use crate::defaults;
use crate::migrate::Ctx;
use std::path::Path;

/// One info line: `auto-rotate: on (pct 95); last rotation: sent for chat <id> at <iso>` (or `off (...)`). Always shown, so an owner
/// who never enabled it can see how.
pub fn section(doc: &mut Doc, ctx: &Ctx) {
    let st = crate::checks::git::util::Settings { home: ctx.home.clone(), env: ctx.env.iter().map(|(k, v)| (k.clone(), v.clone())).collect() };
    let label = defaults::text("auto_rotate.doctor_label");
    if !crate::checks::guardkit::settings::get_bool(&st, defaults::raw("auto_rotate.set_enabled")) {
        doc.infol(format!("{label}: {}", defaults::text("auto_rotate.doctor_off")));
        return;
    }
    // the effective threshold: never below the auto-handover one
    let pct = crate::checks::guardkit::settings::get_num(&st, defaults::raw("auto_rotate.set_pct"))
        .max(crate::checks::guardkit::settings::get_num(&st, defaults::raw("ctxbudget.set_ah_pct")));
    let last = match crate::autorotate::last_rotation(Path::new(&ctx.home)) {
        Some((outcome, id, ts)) => {
            let iso = crate::transcript::jsonl::iso_utc(ts as f64);
            defaults::render("auto_rotate.doctor_last", &[("outcome", &outcome), ("id", &id), ("iso", &iso)])
        }
        None => defaults::text("auto_rotate.doctor_never").to_string(),
    };
    doc.infol(format!("{label}: {}", defaults::render("auto_rotate.doctor_on", &[("pct", &pct), ("last", &last)])));
}
