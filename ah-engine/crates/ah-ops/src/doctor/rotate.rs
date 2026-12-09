//! The auto-rotate line of the doctor (T-321): the switch state and the newest ledger entry. Read-only.
use super::Doc;
use crate::migrate::Ctx;
use crate::defaults;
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
            let iso = chrono_free_iso(ts);
            defaults::render("auto_rotate.doctor_last", &[("outcome", &outcome), ("id", &id), ("iso", &iso)])
        }
        None => defaults::text("auto_rotate.doctor_never").to_string(),
    };
    doc.infol(format!("{label}: {}", defaults::render("auto_rotate.doctor_on", &[("pct", &pct), ("last", &last)])));
}

/// `YYYY-MM-DDTHH:MM:SSZ` of a millisecond epoch (civil-from-days, no date crate).
fn chrono_free_iso(ms: u64) -> String {
    let secs = (ms / 1000) as i64;
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z", rem / 3600, rem % 3600 / 60, rem % 60)
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_iso_text_of_an_epoch_is_right() {
        assert_eq!(super::chrono_free_iso(0), "1970-01-01T00:00:00Z");
        assert_eq!(super::chrono_free_iso(1_796_774_400_000), "2026-12-09T00:00:00Z");
    }
}
