//! The auto-rotate line of the doctor (T-321): the context point, the newest clear and the newest declined one. Read-only.
use super::Doc;
use crate::defaults;
use crate::migrate::Ctx;
use std::path::Path;

/// The context point of the settings, the newest clear, why the newest session at its point was not cleared, and a warning for a clear that
/// was given up or an auto-compact that ran (GH #1442: each one is a defect). Always shown.
pub fn section(doc: &mut Doc, ctx: &Ctx) {
    let st = crate::checks::git::util::Settings { home: ctx.home.clone(), env: ctx.env.iter().map(|(k, v)| (k.clone(), v.clone())).collect() };
    let (label, home) = (defaults::text("auto_rotate.doctor_label"), Path::new(&ctx.home));
    let num = |key: &str| crate::checks::guardkit::settings::get_num(&st, defaults::raw(key));
    let compacts = crate::autorotate::recent_compacts(home, crate::health::now_ms());
    if compacts > 0 {
        doc.warnl(format!("{label}: {}", defaults::render("auto_rotate.doctor_compacts", &[("n", &compacts)])));
    }
    if !crate::checks::guardkit::settings::get_bool(&st, defaults::raw("auto_rotate.set_enabled")) {
        doc.infol(format!("{label}: {}", defaults::text("auto_rotate.doctor_off")));
        return;
    }
    let iso = |ts: u64| crate::transcript::jsonl::iso_utc(ts as f64);
    let last = crate::autorotate::last_rotation(home);
    let shown = match &last {
        Some((outcome, id, ts)) => defaults::render("auto_rotate.doctor_last", &[("outcome", outcome), ("id", id), ("iso", &iso(*ts))]),
        None => defaults::text("auto_rotate.doctor_never").to_string(),
    };
    let declined = match crate::autorotate::last_declined(home) {
        Some((why, ts)) => defaults::render("auto_rotate.doctor_declined", &[("why", &why), ("iso", &iso(ts))]),
        None => defaults::text("auto_rotate.doctor_never").to_string(),
    };
    let (pct, tokens) = (num("ctxbudget.set_ah_pct"), num("ctxbudget.set_ah_max_tokens"));
    let text = defaults::render("auto_rotate.doctor_on", &[("pct", &pct), ("tokens", &tokens), ("last", &shown), ("declined", &declined)]);
    doc.infol(format!("{label}: {text}"));
    if last.is_some_and(|(outcome, _, _)| outcome == defaults::raw("auto_rotate.outcomes").str_field("gave_up")) {
        doc.warnl(format!("{label}: {}", defaults::text("auto_rotate.doctor_gave_up")));
    }
}
