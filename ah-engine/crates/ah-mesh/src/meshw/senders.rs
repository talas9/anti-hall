//! GH #845 (owner, 2026-11-28): mesh senders that are not workspaces. The owner writes as `admin` (a human) and anti-hall's own
//! messages go out as `ah-engine` (a proxy acting on the owner's behalf); neither is ever stamped as the Primary, and nothing
//! impersonates either: `admin` is selectable only by a caller that is not an agent (the owner's room, a plain shell), and
//! `ah-engine` is never selectable from the CLI at all, only by the engine's own call sites. Every row stores its `sender_kind`;
//! a row's kind and rank are read from that stored kind, never from the sender's name. A Primary's and a child's rank come from
//! `rank_primary` / `rank_child`. The rank drives wake privilege (`privileged_rank`), precedence when instructions conflict (the
//! higher rank wins) and display.
use crate::defaults::{self, V};
use crate::meshw::args::Args;
use crate::meshw::common::Obj;

/// A declared (non-workspace) sender, as `mesh_identity.identities` configures it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Declared {
    /// The sender id stored on its messages (the config key).
    pub id: &'static str,
    /// The name shown for it.
    pub display: &'static str,
    /// Its kind (`human`, `human-proxy`, ...), stored on its rows as `sender_kind`.
    pub kind: &'static str,
    /// Its rank.
    pub rank: i64,
    /// The identity it acts for, if it is a proxy.
    pub on_behalf_of: Option<&'static str>,
    /// Whether a CLI caller may declare it (`--as` / the sender variable).
    pub cli: bool,
    /// Whether any agent may send to it (`send --to <id>`): a mailbox of its own that wakes nobody (the owner's).
    pub mailbox: bool,
}

fn field(name: &str) -> &'static str {
    defaults::raw("mesh_identity.identity_fields").str_field(name)
}

fn entry(id: &'static str, v: &'static V) -> Declared {
    let display = v.str_field(field("display"));
    let on_behalf_of = v.str_field(field("on_behalf_of"));
    Declared {
        id,
        display: if display.is_empty() { id } else { display },
        kind: v.str_field(field("kind")),
        rank: v.get(field("rank")).and_then(V::as_integer).unwrap_or_else(|| defaults::num("mesh_identity.rank_child") as i64),
        on_behalf_of: (!on_behalf_of.is_empty()).then_some(on_behalf_of),
        cli: v.get(field("cli")).and_then(V::as_bool).unwrap_or(false),
        mailbox: v.get(field("mailbox")).and_then(V::as_bool).unwrap_or(false),
    }
}

fn all() -> Vec<Declared> {
    defaults::raw("mesh_identity.identities").as_table().map(|t| t.iter().map(|(k, v)| entry(k, v)).collect()).unwrap_or_default()
}

/// The declared identity named `id` (exact), if any.
pub fn declared(id: &str) -> Option<Declared> {
    all().into_iter().find(|d| d.id == id)
}

/// The declared identity named `id` when it has a mailbox (`send --to admin`): rows to it are stored in its own partition and
/// wake nobody.
pub fn mailbox(id: &str) -> Option<Declared> {
    declared(id).filter(|d| d.mailbox)
}

/// The sender of the stored message with mesh seq `seq` (`send --reply-to`), if any.
pub fn sender_of_seq(r: &crate::mesh::MeshReader, seq: i64) -> Option<String> {
    r.conn().prepare_cached(crate::sql::MESH_SENDER_OF_SEQ).ok()?.query_row(rusqlite::params![seq], |row| row.get::<_, String>(0)).ok()
}

/// Whether the stored message with mesh seq `seq` was addressed to `who` (`send --reply-to`: only the addressee's reply links to it).
pub fn seq_addressed_to(r: &crate::mesh::MeshReader, seq: i64, who: &str) -> bool {
    r.conn().prepare_cached(crate::sql::MESH_SEQ_ADDRESSED_TO).ok().is_some_and(|mut s| s.exists(rusqlite::params![seq, who]).unwrap_or(false))
}

/// Whether the stored row `seq` is a direct question (needs a reply, not a broadcast).
pub fn seq_is_direct_question(r: &crate::mesh::MeshReader, seq: i64) -> bool {
    r.conn().prepare_cached(crate::sql::MESH_SEQ_IS_DIRECT_QUESTION).ok().is_some_and(|mut s| s.exists(rusqlite::params![seq]).unwrap_or(false))
}

/// The declared identity whose stored kind is `kind`, if any.
pub fn by_kind(kind: &str) -> Option<Declared> {
    all().into_iter().find(|d| d.kind == kind)
}

/// Whether the caller's environment is an agent's (`mesh_identity.agent_env_markers`, or a host workspace identity, ANY loaded
/// harness's `workspace_id`, other than the identity it asks for): an agent never sends as a declared identity.
fn is_agent(env: &crate::meshw::ident::Env, asked: &str) -> bool {
    defaults::list("mesh_identity.agent_env_markers").iter().any(|k| env.contains_key(*k))
        || crate::meshw::hivecontrol::identity_other_than(env, defaults::text("mesh_write.identity_workspace"), asked)
}

/// Whether an ancestor process of this one is an agent harness (the one walk, `ah_core::procid::agent_ancestor`, the role gate
/// shares).
fn agent_ancestor() -> bool {
    crate::procid::agent_ancestor()
}

/// The ancestry walk of [`agent_ancestor`] from `start`, over the given parent and executable-name lookups.
#[cfg(test)]
fn has_agent_ancestor(start: u32, parent: &dyn Fn(u32) -> Option<u32>, name: &dyn Fn(u32) -> Option<String>) -> bool {
    crate::procid::has_agent_ancestor(start, parent, name)
}

/// The identity a CLI send declares: `--as <id>`, else the `mesh_identity.sender_env` variable. `Ok(None)` when neither is set;
/// `Err(text)` (the refusal) when the caller is an agent, or the id is not declared or not selectable from the CLI.
pub fn cli_declared(env: &crate::meshw::ident::Env, a: &Args) -> Result<Option<Declared>, String> {
    let Some(asked) = a
        .one(defaults::text("mesh_identity.flag_as"))
        .or_else(|| env.get(defaults::text("mesh_identity.sender_env")).map(String::as_str))
        .map(str::trim)
        .filter(|v| !v.is_empty())
    else {
        return Ok(None);
    };
    if is_agent(env, asked) || agent_ancestor() {
        return Err(defaults::render("mesh_identity.msg_agent_refused", &[("name", &asked)]));
    }
    match declared(asked).filter(|d| d.cli) {
        Some(d) => Ok(Some(d)),
        None => {
            let known: Vec<&str> = all().into_iter().filter(|d| d.cli).map(|d| d.id).collect();
            Err(defaults::render("mesh_identity.msg_unknown_sender", &[("name", &asked), ("known", &known.join(", "))]))
        }
    }
}

/// The identity the engine speaks as when IT decides to send (a daemon tick, an escalation, an alert): the declared proxy
/// (`on_behalf_of` set). A verb an agent runs keeps that agent's identity; only a row nobody invoked goes through [`append_as_engine`].
pub fn engine_identity() -> Option<Declared> {
    all().into_iter().find(|d| d.on_behalf_of.is_some())
}

/// The one in-process way to write a mesh row as the engine (GH #845 phase 2). Never reachable from the CLI (`cli = false`). A row
/// to `to` is direct mail; with no `to` it is a broadcast to every reader. The row stores the identity's `sender_kind`, so its rank
/// and its wake prompt classification come from the stored kind, never the name.
pub fn append_as_engine(
    st: &crate::meshw::store::MeshStore,
    to: Option<&str>,
    body: &str,
    urgency: &str,
    ts: i64,
) -> Result<crate::meshw::store::Appended, String> {
    use crate::meshw::store::{mesh_message_hash, mesh_message_row};
    let me = engine_identity().ok_or_else(|| defaults::text("mesh_identity.msg_no_engine_identity").to_string())?;
    let mtype = defaults::text(if to.is_some() { "mesh_write.mtype_direct" } else { "mesh_write.mtype_broadcast" });
    let hash = mesh_message_hash(Some(me.id), to, mtype, urgency, body, &ts.to_string(), false);
    let row = mesh_message_row(Some(me.id), to, to.is_none(), body, ts, urgency, &hash, false, None);
    let audience = to.is_none().then(|| defaults::text("mesh_wake.audience_all"));
    st.append_mesh_row_with(&row, None, audience, Some(me.kind), None).map_err(|e| e.to_string())
}

/// The rank of a sender: its stored kind's declared rank when the row carries one, else the Primary's or a child's (by its id).
/// The sender's name alone never grants a declared rank.
pub fn rank_of(sender: Option<&str>, stored_kind: Option<&str>) -> i64 {
    if let Some(d) = stored_kind.and_then(by_kind) {
        return d.rank;
    }
    if sender.is_some_and(crate::meshw::wakepolicy::is_primary) {
        defaults::num("mesh_identity.rank_primary") as i64
    } else {
        defaults::num("mesh_identity.rank_child") as i64
    }
}

/// Whether a sender of this rank may wake every reader (an `@all`, a question or an urgent broadcast), as the Primary may.
pub fn privileged_rank(rank: i64) -> bool {
    rank >= defaults::num("mesh_identity.privileged_rank") as i64
}

/// The `sender_kind` a send stores: the declared identity's kind, else `mesh_identity.kind_agent`.
pub fn stored_kind(declared: Option<Declared>) -> &'static str {
    declared.map_or(defaults::text("mesh_identity.kind_agent"), |d| d.kind)
}

/// Add who sent a listed row (`fromKind`, `fromRank`, `fromDisplay`, `onBehalfOf`) from the kind the row stores (`senderKind` of
/// the store read); a workspace's row is left as it was.
pub fn put_from(o: &mut Obj, row: &serde_json::Value) {
    let Some(d) = row[defaults::text("mesh_identity.row_kind_field")].as_str().and_then(by_kind) else { return };
    o.put(defaults::text("mesh_identity.key_from_kind"), crate::meshw::common::s(d.kind))
        .put(defaults::text("mesh_identity.key_from_rank"), crate::meshw::common::n(d.rank as f64));
    if d.display != d.id {
        o.put(defaults::text("mesh_identity.key_from_display"), crate::meshw::common::s(d.display));
    }
    if let Some(p) = d.on_behalf_of {
        o.put(defaults::text("mesh_identity.key_on_behalf_of"), crate::meshw::common::s(p));
    }
    // GH #845 item 0: a row from a mailbox identity (the owner) says how to answer it: to the mailbox, never to the Primary
    if d.mailbox && row["sender"].as_str() == Some(d.id) {
        let seq = row["storeSeq"].as_f64().map_or_else(String::new, |q| (q as i64).to_string());
        let hint = defaults::render("mesh_identity.msg_reply_hint", &[("id", &d.id), ("display", &d.display), ("seq", &seq)]);
        o.put(defaults::text("mesh_identity.key_reply_with"), crate::meshw::common::s(&hint));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(words: &[&str]) -> Args {
        crate::meshw::args::parse(&words.iter().map(|w| w.to_string()).collect::<Vec<_>>())
    }

    /// The shipped model: admin (human) > ah-engine (proxy for admin) > Primary > child, ranks read from the stored kind.
    #[test]
    fn the_shipped_ranks_order_admin_engine_primary_child() {
        defaults::init().unwrap();
        let admin = declared("admin").expect("admin is declared");
        let engine = declared("ah-engine").expect("ah-engine is declared");
        let primary = format!("{}x", defaults::text("mesh_write.primary_prefix"));
        assert_eq!(admin.kind, "human");
        assert_eq!((engine.kind, engine.on_behalf_of), ("human-proxy", Some("admin")));
        let (a, e, p, c) =
            (rank_of(Some("admin"), Some(admin.kind)), rank_of(None, Some(engine.kind)), rank_of(Some(&primary), None), rank_of(Some("child-1"), None));
        assert!(a > e && e > p && p > c);
        assert_eq!(rank_of(Some("admin"), None), c, "the name alone grants nothing");
        assert!(privileged_rank(a) && privileged_rank(e) && privileged_rank(p) && !privileged_rank(c));
        assert!(declared("primary").is_none(), "no identity is the Primary");
    }

    /// An agent never declares an identity; a plain caller may declare admin but never ah-engine.
    #[test]
    fn only_a_non_agent_caller_declares_admin_and_nobody_declares_the_engine_from_the_cli() {
        defaults::init().unwrap();
        let flag = format!("--{}", defaults::text("mesh_identity.flag_as"));
        let plain = crate::meshw::ident::Env::default();
        assert_eq!(cli_declared(&plain, &args(&["send", &flag, "admin"])).unwrap().map(|d| d.id), Some("admin"));
        assert!(cli_declared(&plain, &args(&["send", &flag, "ah-engine"])).is_err(), "ah-engine is not selectable from the CLI");
        for marker in defaults::list("mesh_identity.agent_env_markers") {
            let mut env = plain.clone();
            env.insert(marker.to_string(), String::new());
            assert!(cli_declared(&env, &args(&["send", &flag, "admin"])).is_err(), "{marker} marks an agent");
        }
        let mut builder = plain.clone();
        builder.insert(defaults::text("mesh_write.env_builder_id").to_string(), "child-1".into());
        assert!(cli_declared(&builder, &args(&["send", &flag, "admin"])).is_err(), "a child builder is an agent");
        let mut via_env = plain.clone();
        via_env.insert(defaults::text("mesh_identity.sender_env").to_string(), "admin".into());
        assert_eq!(cli_declared(&via_env, &args(&["send"])).unwrap().map(|d| d.id), Some("admin"));
    }

    /// An `env -i` caller carries no marker, but a harness ancestor still marks it an agent; a clean chain (the owner's room server
    /// started from a terminal) does not.
    #[test]
    fn a_harness_ancestor_marks_the_caller_an_agent_whatever_its_environment_says() {
        defaults::init().unwrap();
        // 100 (the caller) <- 90 (env's parent: bash) <- 80 (claude) <- 70 (a terminal launcher)
        let parent = |p: u32| match p {
            100 => Some(90),
            90 => Some(80),
            80 => Some(70),
            70 => Some(1),
            _ => None,
        };
        let forged = |p: u32| {
            Some(
                match p {
                    90 => "bash",
                    80 => "claude",
                    _ => "launchd-child",
                }
                .to_string(),
            )
        };
        assert!(has_agent_ancestor(100, &parent, &forged), "claude two levels up marks the caller an agent");
        let codex = |p: u32| {
            Some(
                match p {
                    80 => "codex",
                    _ => "zsh",
                }
                .to_string(),
            )
        };
        assert!(has_agent_ancestor(100, &parent, &codex));
        let clean = |p: u32| {
            Some(
                match p {
                    90 => "python3",
                    80 => "zsh",
                    _ => "Terminal",
                }
                .to_string(),
            )
        };
        assert!(!has_agent_ancestor(100, &parent, &clean), "a plain python process under a terminal is not an agent");
        let too_far = |p: u32| Some(if p == 70 { "claude" } else { "zsh" }.to_string());
        let deep = |p: u32| Some(p + 1);
        assert!(has_agent_ancestor(1, &deep, &too_far), "depth exhaustion counts as an agent");
        assert!(has_agent_ancestor(100, &|_| None, &forged), "an unreadable parent counts as an agent");
    }

    /// The engine's own sends go through one helper: the row carries the engine id and the proxy kind, a broadcast is addressed to
    /// all, and the stored kind makes its wake prompt a wake row (never mail) while an agent's identical text stays mail.
    #[test]
    fn the_engine_helper_writes_a_row_as_the_proxy_identity() {
        defaults::init().unwrap();
        let d = crate::testtmp::child("test-engine-send", format!("{}", std::process::id()));
        crate::discard::harmless(std::fs::remove_dir_all(&d)); // keep: leftover of an earlier run
        std::fs::create_dir_all(&d).unwrap();
        let st = crate::meshw::store::MeshStore::open(&d.join("devswarm.db")).unwrap();
        let me = engine_identity().expect("a proxy identity is declared");
        assert_eq!((me.id, me.kind), ("ah-engine", "human-proxy"));
        let prompt = format!("{} read your inbox", defaults::text("agent_tracker.wake_prefix"));
        assert!(append_as_engine(&st, Some("child-1"), &prompt, "normal", 1_000).unwrap().inserted);
        assert!(append_as_engine(&st, None, "engine notice", "normal", 1_001).unwrap().inserted);
        let mut rows = Vec::new();
        st.reader()
            .for_each_message("child-1", 0, |m| {
                rows.push(m);
                true
            })
            .unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["sender"], me.id);
        assert_eq!(rows[0][defaults::text("mesh_identity.row_kind_field")], me.kind);
        assert!(crate::meshw::union::is_wake_row(&rows[0]), "the engine's prompt is not mail");
        let mut b = Vec::new();
        st.reader()
            .for_each_message(defaults::text("mesh_write.broadcast_partition"), 0, |m| {
                b.push(m);
                true
            })
            .unwrap();
        assert_eq!((b.len(), b[0]["sender"].as_str()), (1, Some("ah-engine")));
        assert_eq!(rank_of(b[0]["sender"].as_str(), b[0][defaults::text("mesh_identity.row_kind_field")].as_str()), me.rank);
    }
}
