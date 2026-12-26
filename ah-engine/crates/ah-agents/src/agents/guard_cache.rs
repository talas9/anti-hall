//! Read-only guard projections. Cache the tracker seeds and dated transcript facts,
//! never the verdict, child completion evidence or time-dependent liveness.
//! Readers own immutable snapshots. No cache lock covers a file read or a scan.
use super::{Agent, Env, ScriptEdits, State, facts, kind_name, lim, live, pth};
use crate::defaults;
use crate::mem::{BoundedCache, Spec};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{File, Metadata};
use std::os::unix::fs::{FileExt, MetadataExt};
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

#[derive(Clone, Copy, PartialEq, Eq)]
struct Stamp {
    file: (u64, u64),
    len: u64,
    modified: (i64, i64),
    changed: (i64, i64),
}

impl From<Metadata> for Stamp {
    fn from(m: Metadata) -> Self {
        Self { file: (m.dev(), m.ino()), len: m.len(), modified: (m.mtime(), m.mtime_nsec()), changed: (m.ctime(), m.ctime_nsec()) }
    }
}

#[derive(Clone, Hash, PartialEq, Eq)]
struct Scope {
    tracker: PathBuf,
    session: String,
    transcript: String,
    cwd: String,
}

impl Scope {
    fn new(env: &Env, session: &str, transcript: &str, cwd: &str) -> Self {
        Self { tracker: env.dir().join(pth("state")), session: session.into(), transcript: transcript.into(), cwd: cwd.into() }
    }
}

struct Tail {
    registration: live::Registration,
    #[cfg(feature = "test-hooks")]
    read_from: u64,
    stamp: Stamp,
    agent: Agent,
    anchor: Vec<u8>,
    rollout: Vec<u8>,
    weight: usize,
}

struct Projection {
    tracker: Stamp,
    generation: u64,
    // Before live::apply, so even a change to this session never invalidates the tracker parse.
    seeds: Arc<BTreeMap<String, Agent>>,
    base_weight: usize,
    tails: BTreeMap<String, Arc<Tail>>,
}

type Cache = BoundedCache<Scope, Arc<Projection>>;

fn cache() -> &'static Cache {
    static CACHE: OnceLock<Cache> = OnceLock::new();
    CACHE.get_or_init(|| {
        BoundedCache::new(
            crate::mem::global(),
            Spec::new("guard_rows", "mem.guard_rows_soft_bytes", "mem.guard_rows_hard_bytes", "mem.guard_rows_low_water_pct"),
        )
    })
}

// Charge fixed storage and the serialized size of nested collections only when
// they change. Unused histories need not be cloned into each guard request.
fn compact(a: &mut Agent) {
    // These tick timestamps change even on an otherwise identical periodic
    // save. Guards age activity using last_output_ms, never the sampling clock.
    a.seen = 0;
    a.last_series = 0;
    a.samples = Vec::new();
    a.sent_log = Vec::new();
    a.turns = Vec::new();
    a.last_reply = String::new();
    a.watch = false;
}

fn weight(a: &Agent) -> usize {
    // The serialized estimate includes the text but misses the backing
    // arrays of the largest histories (notably many short work words).
    fn storage<T>(items: &Vec<T>) -> usize {
        items.capacity() * size_of::<T>()
    }
    let fixed = size_of::<Agent>() + storage(&a.recent) + storage(&a.work) + storage(&a.files);
    fixed.saturating_add(serde_json::to_vec(a).map_or(usize::MAX, |v| v.len()))
}

fn select(mut st: State, scope: &Scope) -> BTreeMap<String, Agent> {
    let owner = st.agents.values().find(|a| a.path == scope.transcript).map(|a| a.id.clone()).unwrap_or_else(|| scope.session.clone());
    st.agents.retain(|_, a| a.id == owner || a.parent == owner || (!scope.cwd.is_empty() && a.cwd == scope.cwd));
    st.agents
}

// Like agent_scan, assume append-only growth between rotations. Check both
// edges of the previously observed bytes to catch truncate-and-regrow with
// the same inode, including a replacement with an identical final row.
// Growth with an interior rewrite that preserves both edges is indistinguishable
// from an append. This assumption is only for transcripts. save_state replaces
// the tracker by atomic rename, and a new file identity forces a fresh parse.
fn anchor(f: &File, start: u64, end: u64) -> Option<Vec<u8>> {
    let span = end.checked_sub(start)?;
    let width = defaults::num("agent_scan.cache_fingerprint_bytes");
    let head = width.min(span);
    let back = width.min(span - head);
    let mut bytes = vec![0; (head + back) as usize];
    let (prefix, suffix) = bytes.split_at_mut_checked(head as usize)?;
    f.read_exact_at(prefix, start).ok()?;
    f.read_exact_at(suffix, end - back).ok()?;
    Some(bytes)
}

fn rollout_window(file: &File, len: u64, previous: Option<&Tail>) -> Option<Vec<u8>> {
    let start = len.saturating_sub(lim("codex_tail_bytes"));
    let mut window = Vec::with_capacity((len - start) as usize);
    if let Some(t) = previous.filter(|t| t.stamp.len > start)
        && let Some(offset) = t.rollout.len().checked_sub((t.stamp.len - start) as usize)
    {
        window.extend_from_slice(t.rollout.get(offset..)?);
    }
    let kept = window.len();
    window.resize((len - start) as usize, 0);
    file.read_exact_at(window.get_mut(kept..)?, start + kept as u64).ok()?;
    Some(window)
}

fn appended(f: &File, stamp: Stamp, start: u64, old: &Tail) -> bool {
    old.stamp.file == stamp.file
        && stamp.len > old.stamp.len
        && (old.stamp.len == start || (!old.anchor.is_empty() && anchor(f, start, old.stamp.len).as_ref() == Some(&old.anchor)))
}

fn same_window(stamp: Stamp, seed: &Agent, old: &Tail) -> bool {
    // The same first-read or catch-up window must still apply. Once its
    // beginning moves, the previous prefix would preserve expired facts.
    seed.offset <= old.stamp.len && (seed.offset != 0 || stamp.len <= lim("first_read_bytes")) && stamp.len - seed.offset <= lim("read_max_bytes")
}

fn refresh(env: &Env, seed: &Agent, registration: live::Registration, old: Option<&Arc<Tail>>, keep: bool) -> (Agent, bool, Option<Arc<Tail>>) {
    let old = old.filter(|t| t.registration == registration);
    let fresh = || {
        let mut a = seed.clone();
        registration.apply(&mut a, false);
        a
    };
    let codex = seed.kind == kind_name("codex");
    let Some((file, stamp)) = File::open(&seed.path).ok().and_then(|f| f.metadata().ok().map(|m| (f, Stamp::from(m)))) else {
        let mut a = fresh();
        if codex && let Some(mtime) = crate::checks::agent_scan::mtime_ms(std::path::Path::new(&seed.path)) {
            live::codex_state(env, &mut a, mtime as u64);
        }
        return (a, false, None);
    };
    // Match agent_scan::mtime_ms at the millisecond boundary.
    let mtime = stamp.modified.0 as f64 * 1000.0 + stamp.modified.1 as f64 / 1e6;
    if let Some(hit) = old.filter(|t| t.stamp == stamp) {
        let mut a = hit.agent.clone();
        if codex {
            a.finished = seed.finished;
            live::codex_state(env, &mut a, mtime as u64);
        }
        let readable = codex || a.transcript_complete;
        return (a, readable, Some(Arc::clone(hit)));
    }
    let start = if codex { 0 } else { seed.offset };
    let previous = old.map(Arc::as_ref).filter(|t| appended(&file, stamp, start, t));
    let mut a = previous.filter(|t| !codex && same_window(stamp, seed, t)).map_or_else(fresh, |t| t.agent.clone());
    #[cfg(feature = "test-hooks")]
    let read_from = a.offset;
    let mut rollout = None;
    let reusable = if codex {
        if keep {
            rollout = rollout_window(&file, stamp.len, previous);
        }
        live::codex_state_with_tail(env, &mut a, mtime as u64, rollout.as_deref());
        rollout.is_some()
    } else {
        a.script_edits = ScriptEdits::Skip; // this copy is never saved: the tick reads the same lines from its own offset and counts them
        facts::ingest_open(&mut a, env.now_ms, &file, stamp.len)
    };
    let readable = codex || a.transcript_complete;
    let tail = (keep && reusable && std::fs::metadata(&seed.path).map(Stamp::from).is_ok_and(|s| s == stamp)).then(|| {
        let anchor = anchor(&file, start, stamp.len).unwrap_or_default();
        let rollout = rollout.unwrap_or_default();
        let joined = match &registration {
            live::Registration::Present(s) => s.id.capacity() + s.cwd.capacity() + s.status.capacity(),
            _ => 0,
        };
        // Charge the stored clone, whose Vec capacities may differ from
        // the working copy. Tail embeds the Agent already charged here.
        let agent = a.clone();
        let weight = weight(&agent).saturating_add(anchor.capacity() + rollout.capacity() + joined + size_of::<Tail>() - size_of::<Agent>());
        Arc::new(Tail {
            registration,
            #[cfg(feature = "test-hooks")]
            read_from,
            stamp,
            agent,
            anchor,
            rollout,
            weight,
        })
    });
    (a, readable, tail)
}

pub(super) fn project(env: &Env, session: &str, transcript: &str, cwd: &str) -> (State, BTreeSet<String>) {
    let generation = defaults::generation();
    let scope = Scope::new(env, session, transcript, cwd);
    let Some(tracker) = std::fs::metadata(&scope.tracker).ok().filter(|m| m.len() <= lim("state_max_bytes")).map(Stamp::from) else {
        return (State::default(), BTreeSet::new());
    };
    let sessions = live::registry(env);
    let cap = if defaults::has("agent_tracker.guard_cache_entry_bytes")
        && defaults::has("mem.guard_rows_soft_bytes")
        && defaults::has("mem.guard_rows_hard_bytes")
        && defaults::has("mem.guard_rows_low_water_pct")
    {
        defaults::num("agent_tracker.guard_cache_entry_bytes") as usize
    } else {
        0
    };
    let prior = (cap > 0).then(|| cache().get(&scope)).flatten().filter(|p| p.generation == generation);
    let unchanged = prior.as_ref().filter(|p| p.tracker == tracker);
    let (seeds, base_weight) = if let Some(p) = unchanged {
        (Arc::clone(&p.seeds), p.base_weight)
    } else {
        let st = File::open(&scope.tracker).ok().and_then(|f| {
            use std::io::Read;
            let mut bytes = Vec::new();
            f.take(lim("state_max_bytes")).read_to_end(&mut bytes).ok()?;
            serde_json::from_slice(&bytes).ok()
        });
        let Some(st) = st else { return (State::default(), BTreeSet::new()) };
        let mut selected = select(st, &scope);
        let mut bytes = size_of::<Projection>() + size_of::<Scope>() + scope.tracker.as_os_str().len() + session.len() + transcript.len() + cwd.len();
        for (id, a) in &mut selected {
            compact(a);
            bytes = bytes.saturating_add(id.capacity()).saturating_add(weight(a));
        }
        (Arc::new(selected), bytes)
    };
    let mut st = State::default();
    let mut readable = BTreeSet::new();
    let mut tails = BTreeMap::new();
    let mut bytes = base_weight;
    let mut changed = unchanged.is_none();
    for (id, seed) in seeds.iter() {
        // A periodic tracker save can replace the file without changing
        // this agent. Reuse only a scan derived from the same compact seed,
        // including path, offset and completion state. No deep compare on hits.
        let old = prior.as_ref().filter(|p| unchanged.is_some() || p.seeds.get(id) == Some(seed)).and_then(|p| p.tails.get(id));
        let registration = live::registration(seed, sessions.as_deref());
        let (a, known, tail) = refresh(env, seed, registration, old, bytes < cap);
        if known {
            readable.insert(a.id.clone());
        }
        st.agents.insert(id.clone(), a);
        if let Some(t) = tail.filter(|t| bytes.saturating_add(t.weight).saturating_add(id.len()) <= cap) {
            bytes += t.weight + id.len();
            changed |= old.is_none_or(|o| !Arc::ptr_eq(o, &t));
            tails.insert(id.clone(), t);
        } else {
            changed |= old.is_some();
        }
    }
    if changed && bytes <= cap && defaults::generation() == generation && std::fs::metadata(&scope.tracker).map(Stamp::from).is_ok_and(|s| s == tracker) {
        cache().insert(scope, Arc::new(Projection { tracker, generation, seeds, base_weight, tails }), bytes);
    }
    (st, readable)
}

/// Inspect immutable guard cache objects in the facade's tests without
/// exposing their contents or adding instrumentation on production calls.
#[cfg(feature = "test-hooks")]
pub mod guard_probe {
    use super::*;

    /// A retained reference makes identity comparisons safe even after eviction.
    pub struct Snapshot(Arc<Projection>);

    /// Capture the current entry for a scope.
    pub fn snapshot(env: &Env, session: &str, transcript: &str, cwd: &str) -> Option<Snapshot> {
        cache().get(&Scope::new(env, session, transcript, cwd)).map(Snapshot)
    }

    /// Force the next call on this scope through the cold path.
    pub fn evict(env: &Env, session: &str, transcript: &str, cwd: &str) {
        drop(cache().remove(&Scope::new(env, session, transcript, cwd)));
    }

    impl Snapshot {
        /// Same projection and all tails.
        pub fn same_projection(&self, other: &Self) -> bool {
            Arc::ptr_eq(&self.0, &other.0)
        }

        /// Same tracker parse.
        pub fn same_seeds(&self, other: &Self) -> bool {
            Arc::ptr_eq(&self.0.seeds, &other.0.seeds)
        }

        /// Same transcript scan.
        pub fn same_tail(&self, other: &Self, id: &str) -> bool {
            self.0.tails.get(id).zip(other.0.tails.get(id)).is_some_and(|(a, b)| Arc::ptr_eq(a, b))
        }

        /// Offset supplied to the Claude reader on the latest scan.
        pub fn read_from(&self, id: &str) -> Option<u64> {
            self.0.tails.get(id).map(|tail| tail.read_from)
        }

        /// Facts before reconciliation.
        pub fn agent(&self, id: &str) -> Option<&Agent> {
            self.0.tails.get(id).map(|tail| &tail.agent)
        }

        /// Number of retained transcript scans.
        pub fn tails(&self) -> usize {
            self.0.tails.len()
        }

        /// Entry weight charged against the configured cap.
        pub fn bytes(&self) -> usize {
            self.0.base_weight + self.0.tails.iter().map(|(id, tail)| id.len() + tail.weight).sum::<usize>()
        }
    }
}
