//! The auto-rotate line of the doctor (T-321): the switch state and the newest ledger entry. Read-only.
use super::Doc;
use crate::defaults;
use crate::migrate::Ctx;
use std::path::Path;

/// One info line: `auto-rotate: on (pct 95, tokens 270000); last rotation: sent for chat <id> at <iso>` (or `off (...)`). Always shown, so an owner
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
    let tokens = effective_tokens(
        crate::checks::guardkit::settings::get_num(&st, defaults::raw("auto_rotate.set_max_tokens")),
        crate::checks::guardkit::settings::get_num(&st, defaults::raw("ctxbudget.set_ah_max_tokens")),
    );
    let tokens = if tokens > 0.0 { tokens.to_string() } else { defaults::text("auto_rotate.doctor_tokens_none").to_string() };
    let last = match crate::autorotate::last_rotation(Path::new(&ctx.home)) {
        Some((outcome, id, ts)) => {
            let iso = crate::transcript::jsonl::iso_utc(ts as f64);
            defaults::render("auto_rotate.doctor_last", &[("outcome", &outcome), ("id", &id), ("iso", &iso)])
        }
        None => defaults::text("auto_rotate.doctor_never").to_string(),
    };
    doc.infol(format!("{label}: {}", defaults::render("auto_rotate.doctor_on", &[("pct", &pct), ("tokens", &tokens), ("last", &last)])));
}

/// The effective token trigger: autoRotate.maxTokens when positive (never below the handover's own, when that is set), else the handover's
/// own (0 follows it). 0 means no token trigger. Mirrors `arRequest` in engine/logic/auto-rotate.js.
fn effective_tokens(rotate: f64, handover: f64) -> f64 {
    let follow = if handover > 0.0 { handover } else { 0.0 };
    if rotate.floor() > 0.0 { rotate.floor().max(follow) } else { follow }
}

#[cfg(test)]
mod tests {
    use super::effective_tokens;

    #[test]
    fn zero_follows_the_handover_and_a_positive_value_is_a_ceiling() {
        assert_eq!(effective_tokens(0.0, 270_000.0), 270_000.0);
        assert_eq!(effective_tokens(285_000.0, 270_000.0), 285_000.0);
        assert_eq!(effective_tokens(100_000.0, 270_000.0), 270_000.0);
        assert_eq!(effective_tokens(100_000.0, 0.0), 100_000.0);
        assert_eq!(effective_tokens(0.0, 0.0), 0.0);
    }
}
