//! The agent-scan digests a transcript store keeps per session ([`AgentState`]) and the plain types they are made of. They live in
//! the transcript layer because the store and its snapshot hold them; the scan that digests a line and replays a window
//! (`checks::agent_scan::lines`) stays above and reaches this state through the `AGENT_INGEST` registry slot and its own `impl`s.
use crate::defaults;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, VecDeque};

/// A time as the walk holds it (NaN included), stored by its bits so NaN survives a snapshot.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Ts(pub f64);

impl Serialize for Ts {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_u64(self.0.to_bits())
    }
}

impl<'de> Deserialize<'de> for Ts {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Ts, D::Error> {
        Ok(Ts(f64::from_bits(u64::deserialize(d)?)))
    }
}

/// An answer the line gives, or the mark that reaching it raises [`super::Unsupported`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Got<T> {
    /// What the step found.
    Ok(T),
    /// Reaching this step makes the scan one only JavaScript can make.
    Unsupported,
}

/// Which of the tool lists the scan reads a call's name is on.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Class {
    /// The call's name is on the launch list.
    pub launch: bool,
    /// The call's name is on the resume list.
    pub resume: bool,
    /// The call's name is on the send list.
    pub send: bool,
    /// The call's name is on the delivery list.
    pub delivery: bool,
    /// The call's name is on the stop list.
    pub stop: bool,
}

/// The call a result answers, as the store saw it when it read the result. Its name, input and description are not kept: the
/// few an answer is made of are read again from the call's line.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct CallRef {
    /// Offset of the line that made the call.
    pub off: u64,
    /// Which of the scan's tool lists the call's name is on ([`class_of`]).
    pub class: Class,
}

/// A call the store has read and not forgotten.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct CallEntry {
    /// Offset of the line that made the call.
    pub off: u64,
    /// Which of the scan's tool lists the call's name is on.
    pub class: Class,
    /// A hash of the full tool name (a call registered again under another name is told by it).
    pub name_hash: u64,
    /// An answer of it was read past as not delivery evidence (the walk's `dropped_ids`).
    pub dropped: bool,
}

impl CallEntry {
    pub(crate) fn bytes(&self) -> usize {
        defaults::num("transcript.agent_call_bytes") as usize
    }
}

/// The calls the store matches results to, keyed by the 128-bit digest of their id: the open ones (no answer read yet) and the
/// most recently answered ones.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(from = "CallsSer", into = "CallsSer")]
pub struct Calls {
    pub(crate) open: HashMap<u128, CallEntry>,
    pub(crate) open_order: VecDeque<(u64, u128)>,
    pub(crate) answered: HashMap<u128, CallEntry>,
    pub(crate) answered_order: VecDeque<(u64, u128)>,
    pub(crate) bytes: usize,
}

/// [`Calls`] as stored: the live entries in order, with their keys as two halves.
#[derive(Serialize, Deserialize)]
pub(crate) struct CallsSer {
    pub(crate) open: Vec<(u64, u64, CallEntry)>,
    pub(crate) answered: Vec<(u64, u64, CallEntry)>,
}

impl From<Calls> for CallsSer {
    fn from(c: Calls) -> CallsSer {
        let live = |order: &VecDeque<(u64, u128)>, map: &HashMap<u128, CallEntry>| {
            order.iter().filter_map(|(off, k)| map.get(k).filter(|e| e.off == *off).map(|e| ((*k >> 64) as u64, *k as u64, *e))).collect()
        };
        CallsSer { open: live(&c.open_order, &c.open), answered: live(&c.answered_order, &c.answered) }
    }
}

impl From<CallsSer> for Calls {
    fn from(s: CallsSer) -> Calls {
        let mut c = Calls::default();
        for (hi, lo, e) in s.open {
            c.put_open((u128::from(hi) << 64) | u128::from(lo), e);
        }
        for (hi, lo, e) in s.answered {
            c.put_answered((u128::from(hi) << 64) | u128::from(lo), e);
        }
        c
    }
}

impl Calls {
    /// The entry for call key `k`, if known.
    pub fn get(&self, k: u128) -> Option<&CallEntry> {
        self.open.get(&k).or_else(|| self.answered.get(&k))
    }

    /// Stores an open (unanswered) call under `k`.
    pub fn put_open(&mut self, k: u128, e: CallEntry) {
        self.bytes += e.bytes();
        self.open_order.push_back((e.off, k));
        if let Some(old) = self.open.insert(k, e) {
            self.bytes = self.bytes.saturating_sub(old.bytes());
        }
    }

    /// Stores an answered call under `k`.
    pub fn put_answered(&mut self, k: u128, e: CallEntry) {
        self.bytes += e.bytes();
        self.answered_order.push_back((e.off, k));
        if let Some(old) = self.answered.insert(k, e) {
            self.bytes = self.bytes.saturating_sub(old.bytes());
        }
    }

    /// Removes and returns the open call under `k`.
    pub fn take_open(&mut self, k: u128) -> Option<CallEntry> {
        let e = self.open.remove(&k)?;
        self.bytes = self.bytes.saturating_sub(e.bytes());
        Some(e)
    }

    /// Removes and returns the answered call under `k`.
    pub fn take_answered(&mut self, k: u128) -> Option<CallEntry> {
        let e = self.answered.remove(&k)?;
        self.bytes = self.bytes.saturating_sub(e.bytes());
        Some(e)
    }

    /// Drop the calls made before `limit`; the open calls over `open_max` are dropped too, and the latest offset of those is
    /// returned (a window that holds one cannot be answered: its result would be read as a result of an unseen call).
    pub(crate) fn trim(&mut self, limit: u64, open_max: usize, answered_max: usize) -> Option<u64> {
        let mut lost = None;
        while let Some((off, k)) = self.open_order.front().copied() {
            if off >= limit && self.open.len() <= open_max.max(1) {
                break;
            }
            self.open_order.pop_front();
            if self.open.get(&k).is_some_and(|e| e.off == off) {
                self.take_open(k);
                if off >= limit {
                    lost = Some(lost.map_or(off, |l: u64| l.max(off)));
                }
            }
        }
        while let Some((off, k)) = self.answered_order.front().copied() {
            if off >= limit && self.answered.len() <= answered_max.max(1) {
                break;
            }
            self.answered_order.pop_front();
            if self.answered.get(&k).is_some_and(|e| e.off == off) {
                self.take_answered(k);
            }
        }
        // the order queues keep stale slots of answered or re-registered calls until they reach the front: compact them
        if self.open_order.len() > self.open.len() + open_max.max(1) {
            let open = &self.open;
            self.open_order.retain(|(off, k)| open.get(k).is_some_and(|e| e.off == *off));
        }
        if self.answered_order.len() > self.answered.len() + answered_max.max(1) {
            let answered = &self.answered;
            self.answered_order.retain(|(off, k)| answered.get(k).is_some_and(|e| e.off == *off));
        }
        lost
    }
}

/// The `task_status` attachment of a line (step a0).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Att {
    /// Id of the task the attachment refers to.
    pub task_id: String,
    /// Kind of the attachment.
    pub kind: AttKind,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
/// The kind of a task-status attachment.
pub enum AttKind {
    /// A running task: adopted when not launched already.
    Running {
        /// When it was seen.
        t: Got<Ts>,
        /// Where its output goes.
        output_file: String,
        /// The task's description.
        description: String,
        /// The task type.
        task_type: String,
        /// The shell kind.
        shell_kind: String,
    },
    /// A terminal status.
    Terminal,
    /// Neither.
    Other,
}

/// A teammate report the line may carry (adopted only when the teammate was spawned before it).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Idle {
    /// Id of the teammate that reported.
    pub id: String,
    /// `Ok(None)`: not a genuine report of that teammate.
    pub ts: Got<Option<Ts>>,
    /// A plain-text report (a SendMessage to the coordinator) rather than an idle notice; stores made before it lack the field.
    #[serde(default)]
    pub report: bool,
}

/// A teammate spawn result (taken when the result answers a launch call or an unseen call).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Spawn {
    /// Name of the spawned teammate.
    pub name: String,
    /// Agent id returned by the spawn.
    pub agent_id: String,
    /// Tool-use id of the spawn call, when known.
    pub tuid: Option<String>,
}

/// What one text of a content block may say.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TextF {
    /// Bytes of the text (what the retained-text budget counts).
    pub len: u64,
    /// It reads as a launch result: the agent id the text names and the output file.
    pub launch: Option<(Option<String>, String)>,
    /// The resume the text carries, when read.
    pub resume: Got<Option<(String, bool)>>,
    /// Whether the text says the message was queued.
    pub queued: Got<bool>,
    /// The inbox the text names, when read.
    pub inbox: Got<Option<String>>,
}

impl TextF {
    /// Whether the text carries nothing the store needs.
    pub fn trivial(&self) -> bool {
        self.launch.is_none() && self.resume == Got::Ok(None) && self.queued == Got::Ok(false) && self.inbox == Got::Ok(None)
    }
}

/// One result block of a user line that the replay needs.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Block {
    /// Position of the block in the line's block list (to read its texts again).
    pub idx: u32,
    /// Tool-use id of the block, when known.
    pub tuid: Option<String>,
    /// Whether the block is an error result.
    pub is_error: bool,
    /// Whether the block reports the agent or output as gone.
    pub gone: bool,
    /// The call this block answers, when known.
    pub call: Option<CallRef>,
    /// The text parts of the block.
    pub texts: Vec<TextF>,
}

/// One step a line contributes, in the order the walk takes them.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Part {
    /// A task-status attachment part.
    Att(Box<Att>),
    /// An earlier call (its offset) this line registers again under another name after an answer of it was dropped.
    Conflict(u64),
    /// A TaskStop call: `(task_id, tool_use id)`.
    Stop(Box<(String, Option<String>)>),
    /// An id a terminal notification names.
    Notif(Box<str>),
    /// An idle-report part.
    Idle(Box<Idle>),
    /// A spawn-result part.
    Spawn(Box<(Spawn, Option<CallRef>)>),
    /// A content-block part.
    Block(Box<Block>),
}

/// What one line contributes to the walk.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ALine {
    /// Offset of the line's first byte.
    pub off: u64,
    /// Reaching the line raises Unsupported whatever came before.
    pub err: bool,
    /// Timestamp of the line.
    pub ts: Ts,
    /// `toolUseResult.agentId`, when it is an agent id.
    pub sid: Option<String>,
    /// The steps the line contributes, in order.
    pub parts: Vec<Part>,
}

impl ALine {
    /// An empty digest for the line at `off`.
    pub fn new(off: u64) -> ALine {
        ALine { off, err: false, ts: Ts(f64::NAN), sid: None, parts: Vec::new() }
    }

    /// Whether the line contributes no steps.
    pub fn is_empty(&self) -> bool {
        !self.err && self.parts.is_empty()
    }

    /// The content blocks of the line.
    pub fn blocks(&self) -> impl Iterator<Item = &Block> {
        self.parts.iter().filter_map(|p| if let Part::Block(b) = p { Some(&**b) } else { None })
    }

    /// The spawn part, when there is one.
    pub fn spawn(&self) -> Option<&(Spawn, Option<CallRef>)> {
        self.parts.iter().find_map(|p| if let Part::Spawn(s) = p { Some(&**s) } else { None })
    }

    /// Bytes this digest holds, estimated (`fixed` per digest plus every record and string it owns).
    pub fn bytes(&self, fixed: usize) -> usize {
        use std::mem::size_of;
        let s = |x: &String| x.capacity();
        let os = |x: &Option<String>| x.as_ref().map_or(0, String::capacity);
        let text = |t: &TextF| {
            size_of::<TextF>()
                + t.launch.as_ref().map_or(0, |(a, b)| os(a) + s(b))
                + match &t.resume {
                    Got::Ok(Some((a, _))) => s(a),
                    _ => 0,
                }
                + match &t.inbox {
                    Got::Ok(Some(a)) => s(a),
                    _ => 0,
                }
        };
        let part = |p: &Part| {
            size_of::<Part>()
                + match p {
                    Part::Att(a) => {
                        size_of::<Att>()
                            + s(&a.task_id)
                            + match &a.kind {
                                AttKind::Running { output_file, description, task_type, shell_kind, .. } => {
                                    s(output_file) + s(description) + s(task_type) + s(shell_kind)
                                }
                                _ => 0,
                            }
                    }
                    Part::Conflict(_) => 0,
                    Part::Stop(st) => size_of::<(String, Option<String>)>() + s(&st.0) + os(&st.1),
                    Part::Notif(a) => a.len(),
                    Part::Idle(i) => size_of::<Idle>() + s(&i.id),
                    Part::Spawn(sp) => size_of::<(Spawn, Option<CallRef>)>() + s(&sp.0.name) + s(&sp.0.agent_id) + os(&sp.0.tuid),
                    Part::Block(b) => {
                        size_of::<Block>() + os(&b.tuid) + b.texts.iter().map(text).sum::<usize>() + (b.texts.capacity() - b.texts.len()) * size_of::<TextF>()
                    }
                }
        };
        fixed.max(size_of::<Self>())
            + os(&self.sid)
            + self.parts.iter().map(part).sum::<usize>()
            + (self.parts.capacity() - self.parts.len()) * size_of::<Part>()
    }
}

/// A result of an ordinary call: nothing of it is kept but where it and its call are.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Span {
    /// Offset of the result's line.
    pub off: u64,
    /// Offset of the call's line.
    pub call_off: u64,
    /// A hash of the call id.
    pub id: u64,
}

/// FNV-1a hash of an id string.
pub fn id_hash(id: &str) -> u64 {
    id.as_bytes().iter().fold(0xcbf2_9ce4_8422_2325u64, |h, x| (h ^ u64::from(*x)).wrapping_mul(0x0000_0100_0000_01b3))
}

/// Why the store cannot answer a window (the scan then reads it afresh).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Miss {
    /// The window starts before the agent digests the store holds.
    Coverage,
    /// The settings changed since the digests were made, or the two line caps differ.
    Config,
    /// A line read again is not the line the digest was made from.
    Reread,
}

impl Miss {
    /// The telemetry label.
    pub fn label(self) -> &'static str {
        match self {
            Miss::Coverage => "coverage",
            Miss::Config => "config",
            Miss::Reread => "reread",
        }
    }
}

/// The agent digests of one transcript, kept by its store session.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AgentState {
    /// The digests of the recent lines.
    pub lines: VecDeque<ALine>,
    /// The spans of the digested lines.
    pub spans: VecDeque<Span>,
    /// The calls the store has read and not forgotten.
    pub calls: Calls,
    /// Digest of the unterminated last line (replaced at every refresh), with its spans.
    #[serde(skip)]
    pub pending: Option<ALine>,
    #[serde(skip)]
    /// Spans of the unterminated last line.
    pub pending_spans: Vec<Span>,
    /// The unterminated last line is over the line cap (the walk degrades on it).
    #[serde(skip)]
    pub pending_oversize: bool,
    /// A window starting at or after this offset can be answered.
    pub covered_from: u64,
    /// The settings stamp the digests were made under.
    pub stamp: u64,
    /// Bytes of the kept digests and spans (added as they come, recounted at a trim).
    #[serde(skip)]
    pub kept_bytes: usize,
    /// Bytes of the unterminated last line's digest.
    #[serde(skip)]
    pub pending_bytes: usize,
}

/// The settings the digests depend on, hashed (cached per defaults generation).
pub fn config_stamp() -> u64 {
    static CACHE: std::sync::Mutex<Option<(u64, u64)>> = std::sync::Mutex::new(None);
    let generation = defaults::generation();
    let mut c = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((g, s)) = *c
        && g == generation
    {
        return s;
    }
    let text: String =
        defaults::with_prefix(defaults::text("transcript.agent_stamp_prefix")).iter().map(|e| format!("{}={}\n", e.key, e.value.to_json())).collect();
    let s = id_hash(&text);
    *c = Some((generation, s));
    s
}

/// Upward slot: the digest of one line folded into a state (filled by `init()` with the agent scan's `lines::ingest`).
/// The signature of the ingest slot: state, line bytes, offset, last, line index.
type IngestFn = fn(&mut AgentState, &[u8], u64, bool, usize);
static AGENT_INGEST: std::sync::OnceLock<IngestFn> = std::sync::OnceLock::new();

/// Fill [`AGENT_INGEST`] (called by `init()`; the first call wins).
pub fn install_ingest(f: IngestFn) {
    crate::discard::harmless(AGENT_INGEST.set(f).map_err(|_| ())); // keep: already installed by an earlier init in this process
    crate::registry::filled("AGENT_INGEST");
}

impl AgentState {
    /// Fold one line in (`pending`: the unterminated last line, which is digested but changes nothing kept). Nothing is folded in
    /// while the slot is empty (one `registry_missing` line says so).
    pub fn ingest(&mut self, raw: &[u8], off: u64, pending: bool, fixed: usize) {
        match AGENT_INGEST.get() {
            Some(f) => f(self, raw, off, pending, fixed),
            None => {
                crate::registry::missing_slot("AGENT_INGEST");
            }
        }
    }

    /// An empty state that answers no window before `from`.
    pub fn starting_at(from: u64) -> AgentState {
        AgentState { covered_from: from, stamp: config_stamp(), ..AgentState::default() }
    }

    /// Bytes held.
    pub fn bytes(&self) -> usize {
        self.kept_bytes + self.calls.bytes + self.pending_bytes
    }

    /// Charge spare slots to the global store, where evicting a session releases them.
    /// The digest budget uses live bytes: dropping more rows cannot free a deque's backing array.
    pub(super) fn resident_bytes(&self) -> usize {
        let c = &self.calls;
        let map_slots = (c.open.capacity() + c.answered.capacity()) * size_of::<(u128, CallEntry)>();
        let order_slots = (c.open_order.capacity() + c.answered_order.capacity()) * size_of::<(u64, u128)>();
        self.bytes()
            + (map_slots + order_slots).saturating_sub(c.bytes)
            + (self.lines.capacity() - self.lines.len()) * size_of::<ALine>()
            + (self.spans.capacity() - self.spans.len() + self.pending_spans.capacity() - self.pending_spans.len()) * size_of::<Span>()
    }

    /// Recount the bytes held after a snapshot load or settings change.
    pub fn recount(&mut self, fixed: usize) {
        self.calls.bytes = (self.calls.open.len() + self.calls.answered.len()) * defaults::num("transcript.agent_call_bytes") as usize;
        self.kept_bytes = self.lines.iter().map(|l| l.bytes(fixed)).sum::<usize>() + self.spans.len() * std::mem::size_of::<Span>();
        self.pending_bytes = self.pending.as_ref().map_or(0, |l| l.bytes(fixed)) + self.pending_spans.len() * std::mem::size_of::<Span>();
    }

    /// Forget the unterminated last line (a refresh is about to read it again).
    pub fn clear_pending(&mut self, oversize: bool) {
        self.pending = None;
        self.pending_spans.clear();
        self.pending_bytes = 0;
        self.pending_oversize = oversize;
    }

    /// Drop what is older than `size - horizon` and, over `budget` bytes, the oldest digests; the coverage mark rises for every loss.
    pub fn trim(&mut self, size: u64, horizon: u64, budget: usize, open_max: usize, answered_max: usize, fixed: usize) {
        let limit = size.saturating_sub(horizon);
        self.covered_from = self.covered_from.max(limit);
        if let Some(lost) = self.calls.trim(limit, open_max, answered_max) {
            self.covered_from = self.covered_from.max(lost + 1);
        }
        while self.lines.front().is_some_and(|l| l.off < limit) {
            self.pop_line(fixed);
        }
        while self.spans.front().is_some_and(|s| s.off < limit) {
            self.pop_span();
        }
        while self.bytes() > budget {
            let off = match (self.lines.front().map(|l| l.off), self.spans.front().map(|s| s.off)) {
                (Some(a), Some(b)) => a.min(b),
                (Some(a), None) => a,
                (None, Some(b)) => b,
                (None, None) => break,
            };
            while self.lines.front().is_some_and(|l| l.off <= off) {
                self.pop_line(fixed);
            }
            while self.spans.front().is_some_and(|s| s.off <= off) {
                self.pop_span();
            }
            self.covered_from = self.covered_from.max(off + 1);
        }
    }

    pub(crate) fn pop_line(&mut self, fixed: usize) {
        if let Some(l) = self.lines.pop_front() {
            self.kept_bytes = self.kept_bytes.saturating_sub(l.bytes(fixed));
        }
    }

    pub(crate) fn pop_span(&mut self) {
        if self.spans.pop_front().is_some() {
            self.kept_bytes = self.kept_bytes.saturating_sub(std::mem::size_of::<Span>());
        }
    }

    /// Lines held, spans held (for tests and telemetry).
    pub fn counts(&self) -> (usize, usize) {
        (self.lines.len(), self.spans.len())
    }
}
