pub mod pending;

pub use redb::Database;
use redb::{ReadableTable, TableDefinition};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::time::{SystemTime, UNIX_EPOCH};

pub const SCROLL_MAX_MESSAGES: usize = 30;
pub const SCROLL_RETAIN_TAIL: usize = 4;
/// The most text in one chunk, so that its summary is made from all of it. By number alone a chunk held
/// 138 KB in the middle of nine real chats, and the summary read the first 12. Of 24 decisions spread
/// over 157 KB it then kept 3; with chunks of this size all 24. A single longer message is a chunk alone.
pub const MOST_CHUNK_BYTES: usize = 24 * 1024;
/// The most of it that is repeated at the beginning of the next one.
const MOST_TAIL_BYTES: usize = 3 * 1024;
/// How much of the agent's summary of a compacted chat goes to the model: it retells everything.
pub const COMPACTED_CHARS: usize = 3_000;
/// Short commands ("commit and push the change") are where a standing rule matters most; what
/// keeps small talk quiet is `memb_rag::recall`, not the length.
pub const MIN_PROMPT_CHARS_FOR_RETRIEVAL: usize = 20;
/// About as many messages as before chunks had a size: they are smaller now.
pub const DEFAULT_DEDUP_RESET_CHUNKS: u32 = 40;

pub const SCROLLS_TABLE: TableDefinition<&str, &[u8]> = TableDefinition::new("scrolls_v1");
pub const CHUNKS_TABLE: TableDefinition<&str, &[u8]> = TableDefinition::new("scroll_chunks_v1");
pub const SESSION_META_TABLE: TableDefinition<&str, &[u8]> =
    TableDefinition::new("session_meta_v1");
pub const INJECTIONS_TABLE: TableDefinition<&str, &[u8]> =
    TableDefinition::new("session_injections_v1");
/// Which memories recall showed for which message (see `recalls`). Kept as long as the session has
/// messages or chunks that can be read.
pub const RECALLS_TABLE: TableDefinition<&str, &[u8]> = TableDefinition::new("session_recalls_v1");
pub const EVIDENCE_TABLE: TableDefinition<&str, &[u8]> =
    TableDefinition::new("scroll_evidence_staged_v1");
/// The names the owner gave sessions: session id to one line. Only the Inspector shows them. They
/// are never evidence: no chunk, summary, vector or curator prompt holds or reads them.
pub const TITLES_TABLE: TableDefinition<&str, &str> = TableDefinition::new("session_titles_v1");
pub const MAX_SESSION_TITLE_CHARS: usize = 120;
pub const IDLE_SWEEP_MIN_MESSAGES: usize = 15;
pub const DEFAULT_IDLE_MS: u64 = 24 * 60 * 60 * 1000;
pub const MAX_CHUNK_LIST: usize = 100;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    User,
    Assistant,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScrollMessage {
    pub role: Role,
    pub content: String,
    pub ts_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatScroll {
    pub session_id: String,
    pub cli: String,
    pub messages: Vec<ScrollMessage>,
    pub updated_at_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScrollChunk {
    pub chunk_id: String,
    pub session_id: String,
    pub chunk_index: u32,
    pub messages: Vec<ScrollMessage>,
    /// Layer 1 summary, written by the configured model after the chunk exists.
    pub summary: Option<String>,
    pub created_at_ms: u64,
    pub curated: bool,
    /// True when the summarizer saw an explicit user directive ("always use", ...).
    #[serde(default)]
    pub explicit_signal: Option<bool>,
    /// Quantized embedding of `summary`, tagged with the embedding model's identity.
    #[serde(default)]
    pub summary_vec: Option<ChunkVec>,
}

/// An i8-quantized vector plus the identity of the model that made it. Vectors with
/// different tags are never compared.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChunkVec {
    pub model: String,
    pub scale: f32,
    pub data: Vec<i8>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SessionMeta {
    pub total_chunks: u32,
    pub last_active_ms: u64,
    /// The name of the project folder the session was in last (never its path).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<String>,
}

/// How a message begins that is not a reply but the agent's own summary, written when the host
/// compacted the conversation.
pub const COMPACTED: &str =
    "[The agent's summary of the conversation so far, written when the host compacted it]\n";

/// Something the person wrote, with the end of what the assistant had written just before.
#[derive(Debug, Clone, PartialEq)]
pub struct Said {
    pub chunk_id: String,
    pub session_id: String,
    pub ts_ms: u64,
    pub before: String,
    pub text: String,
}

/// Every message of the person in the kept chunks, the newest first and each once.
pub fn all_said(db: &Database) -> Result<Vec<Said>, String> {
    let r = db.begin_read().map_err(|e| e.to_string())?;
    let table = match r.open_table(CHUNKS_TABLE) {
        Ok(table) => table,
        Err(redb::TableError::TableDoesNotExist(_)) => return Ok(Vec::new()),
        Err(e) => return Err(e.to_string()),
    };
    let mut found: Vec<Said> = Vec::new();
    for entry in table.iter().map_err(|e| e.to_string())? {
        let (_, raw) = entry.map_err(|e| e.to_string())?;
        let chunk: ScrollChunk = serde_json::from_slice(raw.value()).map_err(|e| e.to_string())?;
        let mut before = String::new();
        for m in chunk.messages {
            if m.role != Role::User {
                let skip = m.content.chars().count().saturating_sub(SAID_BEFORE_CHARS);
                before = m.content.chars().skip(skip).collect();
                continue;
            }
            let before = std::mem::take(&mut before);
            if is_host_notice(&m.content) {
                continue;
            }
            found.push(Said {
                chunk_id: chunk.chunk_id.clone(),
                session_id: chunk.session_id.clone(),
                ts_ms: m.ts_ms,
                before,
                text: m.content,
            });
        }
    }
    // Chunks of one chat share messages; the copy that knows what came before is the one kept.
    found.sort_by(|a, b| {
        (b.ts_ms, &b.session_id, !b.before.is_empty()).cmp(&(
            a.ts_ms,
            &a.session_id,
            !a.before.is_empty(),
        ))
    });
    found.dedup_by(|a, b| a.ts_ms == b.ts_ms && a.session_id == b.session_id);
    Ok(found)
}

const SAID_BEFORE_CHARS: usize = 200;

/// Keeps the name of the folder a session works in.
pub fn set_session_folder(db: &Database, session_id: &str, folder: &str) -> Result<(), String> {
    let w = db.begin_write().map_err(|e| e.to_string())?;
    let changed = {
        let mut table = w
            .open_table(SESSION_META_TABLE)
            .map_err(|e| e.to_string())?;
        let mut meta = table
            .get(session_id)
            .map_err(|e| e.to_string())?
            .map(|v| serde_json::from_slice::<SessionMeta>(v.value()).map_err(|e| e.to_string()))
            .transpose()?
            .unwrap_or_default();
        let changed = meta.folder.as_deref() != Some(folder);
        if changed {
            meta.folder = Some(folder.to_owned());
            let bytes = serde_json::to_vec(&meta).map_err(|e| e.to_string())?;
            table
                .insert(session_id, bytes.as_slice())
                .map_err(|e| e.to_string())?;
        }
        changed
    };
    if changed {
        w.commit().map_err(|e| e.to_string())
    } else {
        w.abort().map_err(|e| e.to_string())
    }
}

/// The project folder of every session that has one.
pub fn session_folders(
    db: &Database,
) -> Result<std::collections::BTreeMap<String, String>, String> {
    let r = db.begin_read().map_err(|e| e.to_string())?;
    let table = match r.open_table(SESSION_META_TABLE) {
        Ok(table) => table,
        Err(redb::TableError::TableDoesNotExist(_)) => return Ok(Default::default()),
        Err(e) => return Err(e.to_string()),
    };
    let mut all = std::collections::BTreeMap::new();
    for entry in table.iter().map_err(|e| e.to_string())? {
        let (key, value) = entry.map_err(|e| e.to_string())?;
        let meta: SessionMeta = serde_json::from_slice(value.value()).map_err(|e| e.to_string())?;
        if let Some(folder) = meta.folder {
            all.insert(key.value().to_owned(), folder);
        }
    }
    Ok(all)
}

/// The chunks with these ids that the store still holds.
pub fn chunks_by_id(db: &Database, ids: &[String]) -> Result<Vec<ScrollChunk>, String> {
    let r = db.begin_read().map_err(|e| e.to_string())?;
    let table = match r.open_table(CHUNKS_TABLE) {
        Ok(table) => table,
        Err(redb::TableError::TableDoesNotExist(_)) => return Ok(Vec::new()),
        Err(e) => return Err(e.to_string()),
    };
    let mut found = Vec::new();
    for id in ids {
        if let Some(raw) = table.get(id.as_str()).map_err(|e| e.to_string())? {
            found.push(serde_json::from_slice(raw.value()).map_err(|e| e.to_string())?);
        }
    }
    Ok(found)
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Tunable scroll limits (config.toml `[scroll]`); `Default` is the shipped behavior.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScrollLimits {
    pub max_messages: usize,
    pub retain_tail: usize,
    pub min_prompt_chars: usize,
    pub dedup_reset_chunks: u32,
}

impl Default for ScrollLimits {
    fn default() -> Self {
        Self {
            max_messages: SCROLL_MAX_MESSAGES,
            retain_tail: SCROLL_RETAIN_TAIL,
            min_prompt_chars: MIN_PROMPT_CHARS_FOR_RETRIEVAL,
            dedup_reset_chunks: DEFAULT_DEDUP_RESET_CHUNKS,
        }
    }
}

pub fn should_retrieve_for_prompt(latest_user_msg: &str) -> bool {
    should_retrieve_for_prompt_with(latest_user_msg, &ScrollLimits::default())
}

pub fn should_retrieve_for_prompt_with(latest_user_msg: &str, limits: &ScrollLimits) -> bool {
    let prompt = latest_user_msg.trim();
    !is_slash_command(prompt)
        && !is_host_notice(prompt)
        && prompt.chars().count() >= limits.min_prompt_chars
}

/// A message the host wrote in the person's place (a finished background task, a reminder, another agent): kept
/// in the scroll, but nobody asked anything. Words of the person after the notice make it theirs.
pub fn is_host_notice(text: &str) -> bool {
    const TAGS: [&str; 3] = ["task-notification", "system-reminder", "agent-message"];
    let text = text.trim();
    let opens = TAGS.iter().any(|tag| {
        text.strip_prefix(&format!("<{tag}"))
            .is_some_and(|rest| rest.starts_with(['>', ' ']))
    });
    let closes = TAGS.iter().any(|tag| text.ends_with(&format!("</{tag}>")));
    text.starts_with("[SYSTEM NOTIFICATION") || (opens && closes)
}

/// A slash command (`^/[A-Za-z0-9_-]+`, such as `/help` or `/review the diff ...`) is
/// an instruction to the host, not a question: it never triggers retrieval, however long.
/// A path such as `/usr/bin` or `/ not a command` is not one only if it does not start
/// with a slash followed directly by a letter, digit, `_` or `-`.
pub fn is_slash_command(prompt: &str) -> bool {
    let mut chars = prompt.chars();
    chars.next() == Some('/')
        && chars
            .next()
            .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

pub fn is_memory_disabled(cwd: Option<&str>, ignore_dirs: &[String]) -> bool {
    if std::env::var("MEMB_NO_MEMORY").ok().as_deref() == Some("1")
        || std::env::var("MEMB_OFF").ok().as_deref() == Some("1")
        || std::env::var("MEMB_INTERNAL").ok().as_deref() == Some("1")
    {
        return true;
    }
    if let Some(dir) = cwd {
        let norm = dir.replace('\\', "/").to_lowercase();
        for pat in ignore_dirs {
            let needle = pat.replace('\\', "/").replace('*', "").to_lowercase();
            if !needle.is_empty() && norm.contains(&needle) {
                return true;
            }
        }
    }
    false
}

/// What a message takes of a chunk's room: its text as the model is given it, and its role.
fn weight(m: &ScrollMessage) -> usize {
    let text = if m.content.starts_with(COMPACTED) {
        let end = m.content.char_indices().nth(COMPACTED_CHARS);
        end.map_or(m.content.len(), |(at, _)| at)
    } else {
        m.content.len()
    };
    text + "assistant: \n".len()
}

/// How many messages at the end of `messages` are kept for the next chunk.
fn tail_of(messages: &[ScrollMessage], most: usize) -> usize {
    let mut used = 0;
    messages
        .iter()
        .rev()
        .take(most.min(messages.len().saturating_sub(1)))
        .take_while(|m| {
            used += weight(m);
            used <= MOST_TAIL_BYTES
        })
        .count()
}

/// Takes full chunks off the beginning of a chat: each ends before the message that would make it
/// longer than [`MOST_CHUNK_BYTES`], or with its `max_messages`th. What stays is less than a chunk and
/// begins with the end of the last one. With `all` the rest becomes a chunk too.
fn take_chunks(
    messages: &mut Vec<ScrollMessage>,
    max_messages: usize,
    retain_tail: usize,
    all: bool,
) -> Vec<Vec<ScrollMessage>> {
    let mut parts = Vec::new();
    let mut start = 0;
    loop {
        let (mut end, mut used) = (start, 0);
        while end < messages.len() && end - start < max_messages {
            used += weight(&messages[end]);
            if used > MOST_CHUNK_BYTES && end > start {
                break;
            }
            end += 1;
        }
        let is_full = end < messages.len() || end - start >= max_messages;
        if end == start || !(is_full || all) {
            break;
        }
        parts.push(messages[start..end].to_vec());
        let is_last = end == messages.len();
        start = end - tail_of(&messages[start..end], retain_tail);
        if is_last {
            break;
        }
        // The next message must fit beside what is repeated, or nothing would move on.
        while start < end
            && messages[start..=end].iter().map(weight).sum::<usize>() > MOST_CHUNK_BYTES
        {
            start += 1;
        }
    }
    messages.drain(..start);
    parts
}

pub fn append_message(
    db: &Database,
    session_id: &str,
    cli: &str,
    role: Role,
    content: String,
    capture_opt_in: bool,
) -> Result<Option<ScrollChunk>, String> {
    append_message_with(
        db,
        session_id,
        cli,
        role,
        content,
        capture_opt_in,
        &ScrollLimits::default(),
    )
}

pub fn append_message_with(
    db: &Database,
    session_id: &str,
    cli: &str,
    role: Role,
    content: String,
    capture_opt_in: bool,
    limits: &ScrollLimits,
) -> Result<Option<ScrollChunk>, String> {
    append_message_at(
        db,
        session_id,
        cli,
        role,
        content,
        capture_opt_in,
        limits,
        now_ms(),
    )
}

/// `append_message_with` for a message said at `ts`, which may be a while ago.
#[allow(clippy::too_many_arguments)]
pub fn append_message_at(
    db: &Database,
    session_id: &str,
    cli: &str,
    role: Role,
    content: String,
    capture_opt_in: bool,
    limits: &ScrollLimits,
    ts: u64,
) -> Result<Option<ScrollChunk>, String> {
    if limits.retain_tail == 0 || limits.retain_tail >= limits.max_messages {
        return Err("invalid scroll limits".into());
    }
    if !capture_opt_in || is_memory_disabled(None, &[]) {
        return Err("scroll capture is disabled".into());
    }
    let w = db.begin_write().map_err(|e| e.to_string())?;
    let rolled_chunk = {
        let mut scrolls = w.open_table(SCROLLS_TABLE).map_err(|e| e.to_string())?;
        let mut chunks = w.open_table(CHUNKS_TABLE).map_err(|e| e.to_string())?;
        let mut meta_tbl = w
            .open_table(SESSION_META_TABLE)
            .map_err(|e| e.to_string())?;

        let mut scroll = scrolls
            .get(session_id)
            .map_err(|e| e.to_string())?
            .map(|v| serde_json::from_slice::<ChatScroll>(v.value()).map_err(|e| e.to_string()))
            .transpose()?
            .unwrap_or_else(|| ChatScroll {
                session_id: session_id.to_string(),
                cli: cli.to_string(),
                messages: Vec::new(),
                updated_at_ms: ts,
            });

        // In the order it was said, also when a message that waited longer is stored after a newer one.
        let place = scroll.messages.partition_point(|m| m.ts_ms <= ts);
        scroll.messages.insert(
            place,
            ScrollMessage {
                role,
                content,
                ts_ms: ts,
            },
        );
        scroll.updated_at_ms = scroll.updated_at_ms.max(ts);

        let mut meta = meta_tbl
            .get(session_id)
            .map_err(|e| e.to_string())?
            .map(|v| serde_json::from_slice::<SessionMeta>(v.value()).map_err(|e| e.to_string()))
            .transpose()?
            .unwrap_or_default();
        meta.last_active_ms = meta.last_active_ms.max(ts);

        // More than one only for a chat from before chunks had a size.
        let mut emitted = None;
        for messages in take_chunks(
            &mut scroll.messages,
            limits.max_messages,
            limits.retain_tail,
            false,
        ) {
            let chunk_index = meta.total_chunks;
            let chunk_id = format!("chk_{session_id}_{chunk_index:04}");
            let chunk = ScrollChunk {
                chunk_id: chunk_id.clone(),
                session_id: session_id.to_string(),
                chunk_index,
                messages,
                summary: None,
                created_at_ms: ts,
                curated: false,
                explicit_signal: None,
                summary_vec: None,
            };
            let cbytes = serde_json::to_vec(&chunk).map_err(|e| e.to_string())?;
            chunks
                .insert(chunk_id.as_str(), cbytes.as_slice())
                .map_err(|e| e.to_string())?;
            meta.total_chunks += 1;
            emitted = Some(chunk);
        }

        let sbytes = serde_json::to_vec(&scroll).map_err(|e| e.to_string())?;
        let mbytes = serde_json::to_vec(&meta).map_err(|e| e.to_string())?;
        scrolls
            .insert(session_id, sbytes.as_slice())
            .map_err(|e| e.to_string())?;
        meta_tbl
            .insert(session_id, mbytes.as_slice())
            .map_err(|e| e.to_string())?;
        emitted
    };
    w.commit().map_err(|e| e.to_string())?;
    Ok(rolled_chunk)
}

/// Flush at most 100 idle sessions atomically. The last few messages overlap the chunk.
/// Strictly more than `idle_ms` must have elapsed, and 15 messages are required.
pub fn sweep_idle_scrolls(
    db: &Database,
    now_ms: u64,
    idle_ms: u64,
) -> Result<Vec<ScrollChunk>, String> {
    sweep_idle_scrolls_with(
        db,
        now_ms,
        idle_ms,
        IDLE_SWEEP_MIN_MESSAGES,
        SCROLL_RETAIN_TAIL,
    )
}

/// `min_messages` must exceed `retain_tail`, otherwise nothing could be chunked.
pub fn sweep_idle_scrolls_with(
    db: &Database,
    now_ms: u64,
    idle_ms: u64,
    min_messages: usize,
    retain_tail: usize,
) -> Result<Vec<ScrollChunk>, String> {
    if retain_tail == 0 || min_messages <= retain_tail {
        return Err("invalid sweep limits".into());
    }
    sweep_where(db, now_ms, idle_ms, retain_tail, |scroll, _| {
        scroll.messages.len() >= min_messages
    })
}

/// The chats [`sweep_idle_scrolls_with`] leaves alone because they are short: one that has been
/// idle for longer than `idle_ms` is saved as a chunk when the person said something in it that no
/// chunk holds yet. The chunk takes the messages before those along, as every chunk does with the
/// tail of the one before it, so that the new words can be understood.
pub fn sweep_short_scrolls(
    db: &Database,
    now_ms: u64,
    idle_ms: u64,
    retain_tail: usize,
) -> Result<Vec<ScrollChunk>, String> {
    sweep_where(db, now_ms, idle_ms, retain_tail, has_unsaved_words)
}

/// Least the person must have said, in bytes, for a short chat to be worth saving ("ok, thanks").
const SHORT_CHAT_MIN_BYTES: usize = 20;

/// Whether the person wrote [`SHORT_CHAT_MIN_BYTES`] or more in `scroll` that its session's `last` chunk
/// does not hold.
fn has_unsaved_words(scroll: &ChatScroll, last: Option<&ScrollChunk>) -> bool {
    let saved = |m: &ScrollMessage| {
        last.is_some_and(|c| {
            c.messages
                .iter()
                .any(|s| s.ts_ms == m.ts_ms && s.content == m.content)
        })
    };
    scroll
        .messages
        .iter()
        .filter(|m| matches!(m.role, Role::User) && !is_host_notice(&m.content) && !saved(m))
        .map(|m| m.content.trim().len())
        .sum::<usize>()
        >= SHORT_CHAT_MIN_BYTES
}

/// The newest chunk of a session, when it has one.
fn last_chunk(
    chunks: &impl ReadableTable<&'static str, &'static [u8]>,
    metas: &impl ReadableTable<&'static str, &'static [u8]>,
    session: &str,
) -> Result<Option<ScrollChunk>, String> {
    let total = match metas.get(session).map_err(|e| e.to_string())? {
        Some(v) => {
            serde_json::from_slice::<SessionMeta>(v.value())
                .map_err(|e| e.to_string())?
                .total_chunks
        }
        None => 0,
    };
    let Some(index) = total.checked_sub(1) else {
        return Ok(None);
    };
    chunks
        .get(format!("chk_{session}_{index:04}").as_str())
        .map_err(|e| e.to_string())?
        .map(|v| serde_json::from_slice(v.value()).map_err(|e| e.to_string()))
        .transpose()
}

fn sweep_where(
    db: &Database,
    now_ms: u64,
    idle_ms: u64,
    retain_tail: usize,
    wanted: impl Fn(&ChatScroll, Option<&ScrollChunk>) -> bool,
) -> Result<Vec<ScrollChunk>, String> {
    let w = db.begin_write().map_err(|e| e.to_string())?;
    let emitted = {
        let mut scrolls = w.open_table(SCROLLS_TABLE).map_err(|e| e.to_string())?;
        let mut chunks = w.open_table(CHUNKS_TABLE).map_err(|e| e.to_string())?;
        let mut metas = w
            .open_table(SESSION_META_TABLE)
            .map_err(|e| e.to_string())?;
        let mut candidates = Vec::new();
        for entry in scrolls.iter().map_err(|e| e.to_string())? {
            let (key, value) = entry.map_err(|e| e.to_string())?;
            let scroll: ChatScroll =
                serde_json::from_slice(value.value()).map_err(|e| e.to_string())?;
            if scroll.session_id != key.value() {
                return Err("scroll session mismatch".into());
            }
            if now_ms
                .checked_sub(scroll.updated_at_ms)
                .is_some_and(|age| age > idle_ms)
                && wanted(&scroll, last_chunk(&chunks, &metas, key.value())?.as_ref())
            {
                candidates.push(scroll);
                if candidates.len() == MAX_CHUNK_LIST {
                    break;
                }
            }
        }
        let mut result = Vec::with_capacity(candidates.len());
        for mut scroll in candidates {
            let session = scroll.session_id.clone();
            let mut meta = metas
                .get(session.as_str())
                .map_err(|e| e.to_string())?
                .map(|v| {
                    serde_json::from_slice::<SessionMeta>(v.value()).map_err(|e| e.to_string())
                })
                .transpose()?
                .ok_or("missing session metadata")?;
            for messages in take_chunks(&mut scroll.messages, usize::MAX, retain_tail, true) {
                let index = meta.total_chunks;
                let next = index.checked_add(1).ok_or("chunk counter overflow")?;
                let chunk_id = format!("chk_{session}_{index:04}");
                if chunks
                    .get(chunk_id.as_str())
                    .map_err(|e| e.to_string())?
                    .is_some()
                {
                    return Err("chunk already exists".into());
                }
                let chunk = ScrollChunk {
                    chunk_id: chunk_id.clone(),
                    session_id: session.clone(),
                    chunk_index: index,
                    messages,
                    summary: None,
                    created_at_ms: now_ms,
                    curated: false,
                    explicit_signal: None,
                    summary_vec: None,
                };
                meta.total_chunks = next;
                let cb = serde_json::to_vec(&chunk).map_err(|e| e.to_string())?;
                chunks
                    .insert(chunk_id.as_str(), cb.as_slice())
                    .map_err(|e| e.to_string())?;
                result.push(chunk);
            }
            let sb = serde_json::to_vec(&scroll).map_err(|e| e.to_string())?;
            let mb = serde_json::to_vec(&meta).map_err(|e| e.to_string())?;
            scrolls
                .insert(session.as_str(), sb.as_slice())
                .map_err(|e| e.to_string())?;
            metas
                .insert(session.as_str(), mb.as_slice())
                .map_err(|e| e.to_string())?;
        }
        result
    };
    w.commit().map_err(|e| e.to_string())?;
    Ok(emitted)
}

/// Returns uncurated, not-yet-staged chunks, capped at 100.
pub fn list_uncurated_chunks(db: &Database, limit: usize) -> Result<Vec<ScrollChunk>, String> {
    let r = db.begin_read().map_err(|e| e.to_string())?;
    let chunks = match r.open_table(CHUNKS_TABLE) {
        Ok(table) => table,
        Err(redb::TableError::TableDoesNotExist(_)) => return Ok(Vec::new()),
        Err(e) => return Err(e.to_string()),
    };
    let staged = match r.open_table(EVIDENCE_TABLE) {
        Ok(table) => Some(table),
        Err(redb::TableError::TableDoesNotExist(_)) => None,
        Err(e) => return Err(e.to_string()),
    };
    let mut result = Vec::new();
    if limit == 0 {
        return Ok(result);
    }
    for entry in chunks.iter().map_err(|e| e.to_string())? {
        let (key, value) = entry.map_err(|e| e.to_string())?;
        let chunk: ScrollChunk =
            serde_json::from_slice(value.value()).map_err(|e| e.to_string())?;
        if chunk.chunk_id != key.value() {
            return Err("chunk id mismatch".into());
        }
        if !chunk.curated
            && match &staged {
                Some(t) => t.get(key.value()).map_err(|e| e.to_string())?.is_none(),
                None => true,
            }
        {
            result.push(chunk);
            if result.len() == limit.min(MAX_CHUNK_LIST) {
                break;
            }
        }
    }
    Ok(result)
}

/// Atomically records that the persisted chunk has been staged as evidence.
/// Does not curate or remove the chunk. False means it was already staged.
pub fn stage_chunk_evidence(db: &Database, chunk_id: &str) -> Result<bool, String> {
    let w = db.begin_write().map_err(|e| e.to_string())?;
    let inserted = {
        let chunks = w.open_table(CHUNKS_TABLE).map_err(|e| e.to_string())?;
        let mut staged = w.open_table(EVIDENCE_TABLE).map_err(|e| e.to_string())?;
        let raw = chunks
            .get(chunk_id)
            .map_err(|e| e.to_string())?
            .ok_or("chunk not found")?;
        let chunk: ScrollChunk = serde_json::from_slice(raw.value()).map_err(|e| e.to_string())?;
        if chunk.chunk_id != chunk_id {
            return Err("chunk id mismatch".into());
        }
        if staged.get(chunk_id).map_err(|e| e.to_string())?.is_some() {
            false
        } else {
            staged
                .insert(chunk_id, now_ms().to_string().as_bytes())
                .map_err(|e| e.to_string())?;
            true
        }
    };
    w.commit().map_err(|e| e.to_string())?;
    Ok(inserted)
}

/// Staged, not yet curated chunks in chunk-id order (not time order), capped at `limit` (at most 100).
pub fn list_staged_chunks(db: &Database, limit: usize) -> Result<Vec<ScrollChunk>, String> {
    let r = db.begin_read().map_err(|e| e.to_string())?;
    let (chunks, staged) = match (r.open_table(CHUNKS_TABLE), r.open_table(EVIDENCE_TABLE)) {
        (Ok(c), Ok(s)) => (c, s),
        (Err(redb::TableError::TableDoesNotExist(_)), _)
        | (_, Err(redb::TableError::TableDoesNotExist(_))) => return Ok(Vec::new()),
        (Err(e), _) | (_, Err(e)) => return Err(e.to_string()),
    };
    let mut result = Vec::new();
    for entry in staged.iter().map_err(|e| e.to_string())? {
        if result.len() >= limit.min(MAX_CHUNK_LIST) {
            break;
        }
        let (key, _) = entry.map_err(|e| e.to_string())?;
        let Some(raw) = chunks.get(key.value()).map_err(|e| e.to_string())? else {
            continue;
        };
        let chunk: ScrollChunk = serde_json::from_slice(raw.value()).map_err(|e| e.to_string())?;
        if chunk.chunk_id != key.value() {
            return Err("chunk id mismatch".into());
        }
        if !chunk.curated {
            result.push(chunk);
        }
    }
    Ok(result)
}

/// Marks chunks as curated (handled) and removes their staging rows. The raw chunk
/// text is kept; it is simply no longer offered for curation. Unknown ids are skipped.
pub fn mark_chunks_curated(db: &Database, chunk_ids: &[String]) -> Result<usize, String> {
    let w = db.begin_write().map_err(|e| e.to_string())?;
    let mut done = 0;
    {
        let mut chunks = w.open_table(CHUNKS_TABLE).map_err(|e| e.to_string())?;
        let mut staged = w.open_table(EVIDENCE_TABLE).map_err(|e| e.to_string())?;
        for id in chunk_ids {
            let raw = chunks
                .get(id.as_str())
                .map_err(|e| e.to_string())?
                .map(|v| v.value().to_vec());
            let Some(raw) = raw else { continue };
            let mut chunk: ScrollChunk = serde_json::from_slice(&raw).map_err(|e| e.to_string())?;
            chunk.curated = true;
            let bytes = serde_json::to_vec(&chunk).map_err(|e| e.to_string())?;
            chunks
                .insert(id.as_str(), bytes.as_slice())
                .map_err(|e| e.to_string())?;
            staged.remove(id.as_str()).map_err(|e| e.to_string())?;
            done += 1;
        }
    }
    w.commit().map_err(|e| e.to_string())?;
    Ok(done)
}

/// Enforces the staging time limit: chunks staged longer than `ttl_ms` ago (and not
/// curated) leave staging and are marked curated, so they are no longer offered. Raw
/// chunk text is not deleted. A legacy staging row without a timestamp is aged from
/// the chunk's creation time. Returns how many chunks expired.
pub fn expire_staged_chunks(db: &Database, now_ms: u64, ttl_ms: u64) -> Result<usize, String> {
    let expired: Vec<String> = {
        let r = db.begin_read().map_err(|e| e.to_string())?;
        let (chunks, staged) = match (r.open_table(CHUNKS_TABLE), r.open_table(EVIDENCE_TABLE)) {
            (Ok(c), Ok(s)) => (c, s),
            (Err(redb::TableError::TableDoesNotExist(_)), _)
            | (_, Err(redb::TableError::TableDoesNotExist(_))) => return Ok(0),
            (Err(e), _) | (_, Err(e)) => return Err(e.to_string()),
        };
        let mut out = Vec::new();
        for entry in staged.iter().map_err(|e| e.to_string())? {
            let (key, value) = entry.map_err(|e| e.to_string())?;
            let staged_at = std::str::from_utf8(value.value())
                .ok()
                .and_then(|t| t.parse::<u64>().ok())
                .filter(|&t| t > 1);
            let at = match staged_at {
                Some(t) => t,
                None => match chunks.get(key.value()).map_err(|e| e.to_string())? {
                    Some(raw) => {
                        serde_json::from_slice::<ScrollChunk>(raw.value())
                            .map_err(|e| e.to_string())?
                            .created_at_ms
                    }
                    None => 0,
                },
            };
            if now_ms.saturating_sub(at) > ttl_ms {
                out.push(key.value().to_string());
            }
        }
        out
    };
    if expired.is_empty() {
        return Ok(0);
    }
    let w = db.begin_write().map_err(|e| e.to_string())?;
    {
        let mut chunks = w.open_table(CHUNKS_TABLE).map_err(|e| e.to_string())?;
        let mut staged = w.open_table(EVIDENCE_TABLE).map_err(|e| e.to_string())?;
        for id in &expired {
            let raw = chunks
                .get(id.as_str())
                .map_err(|e| e.to_string())?
                .map(|v| v.value().to_vec());
            if let Some(raw) = raw {
                let mut chunk: ScrollChunk =
                    serde_json::from_slice(&raw).map_err(|e| e.to_string())?;
                chunk.curated = true;
                let bytes = serde_json::to_vec(&chunk).map_err(|e| e.to_string())?;
                chunks
                    .insert(id.as_str(), bytes.as_slice())
                    .map_err(|e| e.to_string())?;
            }
            staged.remove(id.as_str()).map_err(|e| e.to_string())?;
        }
    }
    w.commit().map_err(|e| e.to_string())?;
    Ok(expired.len())
}

/// Chunks that have no summary yet, in chunk-id order, at most `limit` (at most 100).
pub fn list_unsummarized_chunks(db: &Database, limit: usize) -> Result<Vec<ScrollChunk>, String> {
    list_chunks_where(db, limit, |c| c.summary.is_none())
}

/// Chunks that have a summary but no vector yet (for example the embedding backend was
/// off when they were summarized).
pub fn list_unembedded_chunks(db: &Database, limit: usize) -> Result<Vec<ScrollChunk>, String> {
    list_chunks_where(db, limit, |c| {
        c.summary.is_some() && c.summary_vec.is_none()
    })
}

fn list_chunks_where(
    db: &Database,
    limit: usize,
    keep: impl Fn(&ScrollChunk) -> bool,
) -> Result<Vec<ScrollChunk>, String> {
    let r = db.begin_read().map_err(|e| e.to_string())?;
    let chunks = match r.open_table(CHUNKS_TABLE) {
        Ok(table) => table,
        Err(redb::TableError::TableDoesNotExist(_)) => return Ok(Vec::new()),
        Err(e) => return Err(e.to_string()),
    };
    let mut out = Vec::new();
    for entry in chunks.iter().map_err(|e| e.to_string())? {
        if out.len() >= limit.min(MAX_CHUNK_LIST) {
            break;
        }
        let (key, value) = entry.map_err(|e| e.to_string())?;
        let chunk: ScrollChunk =
            serde_json::from_slice(value.value()).map_err(|e| e.to_string())?;
        if chunk.chunk_id != key.value() {
            return Err("chunk id mismatch".into());
        }
        if keep(&chunk) {
            out.push(chunk);
        }
    }
    Ok(out)
}

/// Stores a summary (and the explicit-directive flag) on an existing chunk. A chunk that
/// already has a summary keeps it: false means nothing was written.
pub fn set_chunk_summary(
    db: &Database,
    chunk_id: &str,
    summary: &str,
    explicit_signal: bool,
) -> Result<bool, String> {
    update_chunk(db, chunk_id, |c| {
        if c.summary.is_some() {
            return false;
        }
        c.summary = Some(summary.to_string());
        c.explicit_signal = Some(explicit_signal);
        true
    })
}

/// Stores the summary vector on a chunk that has a summary but no vector.
pub fn set_chunk_vector(db: &Database, chunk_id: &str, vector: ChunkVec) -> Result<bool, String> {
    update_chunk(db, chunk_id, |c| {
        if c.summary.is_none() || c.summary_vec.is_some() {
            return false;
        }
        c.summary_vec = Some(vector);
        true
    })
}

fn update_chunk(
    db: &Database,
    chunk_id: &str,
    change: impl FnOnce(&mut ScrollChunk) -> bool,
) -> Result<bool, String> {
    let w = db.begin_write().map_err(|e| e.to_string())?;
    let changed = {
        let mut chunks = w.open_table(CHUNKS_TABLE).map_err(|e| e.to_string())?;
        let raw = chunks
            .get(chunk_id)
            .map_err(|e| e.to_string())?
            .map(|v| v.value().to_vec())
            .ok_or("chunk not found")?;
        let mut chunk: ScrollChunk = serde_json::from_slice(&raw).map_err(|e| e.to_string())?;
        if chunk.chunk_id != chunk_id {
            return Err("chunk id mismatch".into());
        }
        let changed = change(&mut chunk);
        if changed {
            let bytes = serde_json::to_vec(&chunk).map_err(|e| e.to_string())?;
            chunks
                .insert(chunk_id, bytes.as_slice())
                .map_err(|e| e.to_string())?;
        }
        changed
    };
    w.commit().map_err(|e| e.to_string())?;
    Ok(changed)
}

/// What the captured sessions hold, without any conversation text (`session_openers` is the only function that returns some): per session its client, how
/// many messages are still open, how many chunks it made and when it last moved; per chunk (the
/// newest `max_chunks`) its place in the session, size and state (`waiting` = captured and not
/// yet staged for the curator, `staged`, `curated`), and whether it has a summary and a vector.
/// `totals` counts every chunk, not only the newest ones.
pub fn evidence_overview(
    db: &Database,
    max_sessions: usize,
    max_chunks: usize,
) -> Result<serde_json::Value, String> {
    use serde_json::json;
    let r = db.begin_read().map_err(|e| e.to_string())?;
    let mut sessions: Vec<(u64, serde_json::Value)> = Vec::new();
    match r.open_table(SCROLLS_TABLE) {
        Ok(table) => {
            let metas = match r.open_table(SESSION_META_TABLE) {
                Ok(t) => Some(t),
                Err(redb::TableError::TableDoesNotExist(_)) => None,
                Err(e) => return Err(e.to_string()),
            };
            for entry in table.iter().map_err(|e| e.to_string())? {
                let (key, value) = entry.map_err(|e| e.to_string())?;
                let scroll: ChatScroll =
                    serde_json::from_slice(value.value()).map_err(|e| e.to_string())?;
                let meta = match &metas {
                    Some(t) => t
                        .get(key.value())
                        .map_err(|e| e.to_string())?
                        .and_then(|v| serde_json::from_slice::<SessionMeta>(v.value()).ok()),
                    None => None,
                };
                let (chunks, last) = meta.map_or((0, scroll.updated_at_ms), |m| {
                    (m.total_chunks, m.last_active_ms.max(scroll.updated_at_ms))
                });
                let first_ms = scroll.messages.first().map_or(0, |m| m.ts_ms);
                sessions.push((
                    last,
                    json!({"session": key.value(), "cli": scroll.cli, "open_messages": scroll.messages.len(), "chunks": chunks, "last_active_ms": last,
                           "first_ms": first_ms}),
                ));
            }
        }
        Err(redb::TableError::TableDoesNotExist(_)) => {}
        Err(e) => return Err(e.to_string()),
    }
    sessions.sort_by_key(|s| std::cmp::Reverse(s.0));
    sessions.truncate(max_sessions);

    let (mut waiting, mut staged_n, mut curated_n) = (0usize, 0usize, 0usize);
    let mut chunks: Vec<(u64, serde_json::Value)> = Vec::new();
    // Per session: the chunk counts by state.
    let mut by_state: std::collections::HashMap<String, [u32; 3]> = Default::default();
    match r.open_table(CHUNKS_TABLE) {
        Ok(table) => {
            let staged = match r.open_table(EVIDENCE_TABLE) {
                Ok(t) => Some(t),
                Err(redb::TableError::TableDoesNotExist(_)) => None,
                Err(e) => return Err(e.to_string()),
            };
            for entry in table.iter().map_err(|e| e.to_string())? {
                let (key, value) = entry.map_err(|e| e.to_string())?;
                let chunk: ScrollChunk =
                    serde_json::from_slice(value.value()).map_err(|e| e.to_string())?;
                let is_staged = match &staged {
                    Some(t) => t.get(key.value()).map_err(|e| e.to_string())?.is_some(),
                    None => false,
                };
                let state = if chunk.curated {
                    curated_n += 1;
                    "curated"
                } else if is_staged {
                    staged_n += 1;
                    "staged"
                } else {
                    waiting += 1;
                    "waiting"
                };
                by_state.entry(chunk.session_id.clone()).or_default()[[
                    "waiting", "staged", "curated",
                ]
                .iter()
                .position(|x| *x == state)
                .unwrap_or(0)] += 1;
                chunks.push((
                    chunk.created_at_ms,
                    json!({"chunk": chunk.chunk_id, "session": chunk.session_id, "index": chunk.chunk_index,
                           "messages": chunk.messages.len(), "created_ms": chunk.created_at_ms, "state": state,
                           "summarized": chunk.summary.is_some(), "embedded": chunk.summary_vec.is_some(),
                           "explicit_signal": chunk.explicit_signal.unwrap_or(false)}),
                ));
            }
        }
        Err(redb::TableError::TableDoesNotExist(_)) => {}
        Err(e) => return Err(e.to_string()),
    }
    for (_, v) in sessions.iter_mut() {
        let id = v["session"].as_str().unwrap_or_default().to_string();
        let [w, st, c] = by_state.get(&id).copied().unwrap_or_default();
        v["chunk_states"] = json!({"waiting": w, "staged": st, "curated": c});
    }
    let total = chunks.len();
    chunks.sort_by_key(|c| std::cmp::Reverse(c.0));
    chunks.truncate(max_chunks);
    Ok(json!({
        "sessions": sessions.into_iter().map(|s| s.1).collect::<Vec<_>>(),
        "chunks": chunks.into_iter().map(|c| c.1).collect::<Vec<_>>(),
        "totals": {"chunks": total, "waiting": waiting, "staged": staged_n, "curated": curated_n},
    }))
}

/// The owner's name for a session as it is stored: one line, whitespace collapsed. Empty means
/// "no name of its own".
pub fn session_title(text: &str) -> Result<String, String> {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.chars().any(char::is_control) {
        return Err("a title is plain text on one line".into());
    }
    if line.chars().count() > MAX_SESSION_TITLE_CHARS {
        return Err(format!(
            "a title is at most {MAX_SESSION_TITLE_CHARS} characters"
        ));
    }
    Ok(line)
}

/// Whether anything of this session was captured.
pub fn session_exists(db: &Database, session: &str) -> Result<bool, String> {
    let r = db.begin_read().map_err(|e| e.to_string())?;
    for table in [SCROLLS_TABLE, SESSION_META_TABLE] {
        match r.open_table(table) {
            Ok(t) if t.get(session).map_err(|e| e.to_string())?.is_some() => return Ok(true),
            Ok(_) | Err(redb::TableError::TableDoesNotExist(_)) => {}
            Err(e) => return Err(e.to_string()),
        }
    }
    Ok(false)
}

/// Names a session, or with an empty title takes its name away. Nothing else is written: the
/// messages, chunks and summaries the curator reads stay as they are.
pub fn set_session_title(db: &Database, session: &str, title: &str) -> Result<(), String> {
    let title = session_title(title)?;
    if !session_exists(db, session)? {
        return Err("no such session".into());
    }
    let w = db.begin_write().map_err(|e| e.to_string())?;
    {
        let mut titles = w.open_table(TITLES_TABLE).map_err(|e| e.to_string())?;
        if title.is_empty() {
            titles.remove(session).map_err(|e| e.to_string())?;
        } else {
            titles
                .insert(session, title.as_str())
                .map_err(|e| e.to_string())?;
        }
    }
    w.commit().map_err(|e| e.to_string())
}

/// What names each captured session: the owner's own `name` when there is one, its first summarized chunk's summary when it has one, else the first
/// words the user wrote in the live scroll, each cut to one line. This is conversation text; the caller
/// decides who may see it.
pub fn session_openers(db: &Database, max_sessions: usize) -> Result<serde_json::Value, String> {
    use serde_json::json;
    let r = db.begin_read().map_err(|e| e.to_string())?;
    let mut opens: Vec<(u64, String, String)> = Vec::new();
    match r.open_table(SCROLLS_TABLE) {
        Ok(table) => {
            for entry in table.iter().map_err(|e| e.to_string())? {
                let (key, value) = entry.map_err(|e| e.to_string())?;
                let scroll: ChatScroll =
                    serde_json::from_slice(value.value()).map_err(|e| e.to_string())?;
                let first = scroll
                    .messages
                    .iter()
                    .find(|m| matches!(m.role, Role::User) && !is_host_notice(&m.content))
                    .map(|m| {
                        if !m.content.is_empty() {
                            snippet(&m.content, 160)
                        } else {
                            String::new()
                        }
                    })
                    .unwrap_or_default();
                opens.push((scroll.updated_at_ms, key.value().to_string(), first));
            }
        }
        Err(redb::TableError::TableDoesNotExist(_)) => {}
        Err(e) => return Err(e.to_string()),
    }
    opens.sort_by_key(|o| std::cmp::Reverse(o.0));
    opens.truncate(max_sessions);
    let wanted: std::collections::HashSet<String> = opens.iter().map(|o| o.1.clone()).collect();
    let mut topics: std::collections::HashMap<String, (u32, String)> = Default::default();
    match r.open_table(CHUNKS_TABLE) {
        Ok(table) => {
            for entry in table.iter().map_err(|e| e.to_string())? {
                let (_, value) = entry.map_err(|e| e.to_string())?;
                let chunk: ScrollChunk =
                    serde_json::from_slice(value.value()).map_err(|e| e.to_string())?;
                if !wanted.contains(&chunk.session_id) {
                    continue;
                }
                if let Some(text) = chunk.summary.as_ref().filter(|t| !t.is_empty()) {
                    let better = topics
                        .get(&chunk.session_id)
                        .is_none_or(|(i, _)| chunk.chunk_index < *i);
                    if better {
                        topics.insert(
                            chunk.session_id.clone(),
                            (chunk.chunk_index, snippet(text, 160)),
                        );
                    }
                }
            }
        }
        Err(redb::TableError::TableDoesNotExist(_)) => {}
        Err(e) => return Err(e.to_string()),
    }
    let mut names: std::collections::BTreeMap<String, String> = Default::default();
    match r.open_table(TITLES_TABLE) {
        Ok(table) => {
            for entry in table.iter().map_err(|e| e.to_string())? {
                let (key, value) = entry.map_err(|e| e.to_string())?;
                if !value.value().is_empty() {
                    names.insert(key.value().to_string(), value.value().to_string());
                }
            }
        }
        Err(redb::TableError::TableDoesNotExist(_)) => {}
        Err(e) => return Err(e.to_string()),
    }
    let mut rows: Vec<serde_json::Value> = opens
        .into_iter()
        .map(|(_, id, first)| {
            let topic = topics.get(&id).map_or("", |t| t.1.as_str());
            let name = names.remove(&id).unwrap_or_default();
            json!({"session": id, "name": name, "topic": topic, "opens_with": first})
        })
        .collect();
    // A named session whose live scroll was cleaned up, or is past the cap, keeps its name.
    rows.extend(
        names
            .into_iter()
            .map(|(id, name)| json!({"session": id, "name": name, "topic": "", "opens_with": ""})),
    );
    Ok(json!({"sessions": rows}))
}

/// One line of text for a list: whitespace collapsed, cut to `max` characters with an ellipsis.
fn snippet(text: &str, max: usize) -> String {
    let flat: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= max {
        flat
    } else {
        let mut cut: String = flat.chars().take(max).collect();
        cut.push('…');
        cut
    }
}

/// Read-only view of one live (not yet chunked) scroll. Used by hooks to avoid
/// recording the same turn twice when a host fires its stop event repeatedly.
pub fn read_scroll(db: &Database, session_id: &str) -> Result<Option<ChatScroll>, String> {
    let r = db.begin_read().map_err(|e| e.to_string())?;
    let table = match r.open_table(SCROLLS_TABLE) {
        Ok(table) => table,
        Err(redb::TableError::TableDoesNotExist(_)) => return Ok(None),
        Err(e) => return Err(e.to_string()),
    };
    let Some(raw) = table.get(session_id).map_err(|e| e.to_string())? else {
        return Ok(None);
    };
    serde_json::from_slice(raw.value())
        .map(Some)
        .map_err(|e| e.to_string())
}

/// Phase 4 storage hygiene: deletes scrolls with fewer than `thin_below` messages that
/// have not changed for `older_than_ms` (what is left of a session after its chunks were
/// saved, or a chat in which next to nothing was said). One in which the person wrote
/// `SHORT_CHAT_MIN_BYTES` or more that no chunk holds stays until [`sweep_short_scrolls`] has saved
/// it; a shorter one goes unsaved. Chunks and nodes are never touched, and the
/// per-session chunk counter is kept while the session has chunks (a new chunk must not
/// reuse an old chunk id). Returns how many scrolls were removed.
pub fn prune_thin_idle_scrolls(
    db: &Database,
    now_ms: u64,
    thin_below: usize,
    older_than_ms: u64,
) -> Result<usize, String> {
    let w = db.begin_write().map_err(|e| e.to_string())?;
    let mut doomed: Vec<String> = Vec::new();
    {
        let scrolls = w.open_table(SCROLLS_TABLE).map_err(|e| e.to_string())?;
        let chunks = w.open_table(CHUNKS_TABLE).map_err(|e| e.to_string())?;
        let metas = w
            .open_table(SESSION_META_TABLE)
            .map_err(|e| e.to_string())?;
        for entry in scrolls.iter().map_err(|e| e.to_string())? {
            let (key, value) = entry.map_err(|e| e.to_string())?;
            let scroll: ChatScroll =
                serde_json::from_slice(value.value()).map_err(|e| e.to_string())?;
            if scroll.messages.len() < thin_below
                && now_ms.saturating_sub(scroll.updated_at_ms) > older_than_ms
                && !has_unsaved_words(&scroll, last_chunk(&chunks, &metas, key.value())?.as_ref())
            {
                doomed.push(key.value().to_owned());
            }
        }
    }
    {
        let mut scrolls = w.open_table(SCROLLS_TABLE).map_err(|e| e.to_string())?;
        let mut metas = w
            .open_table(SESSION_META_TABLE)
            .map_err(|e| e.to_string())?;
        let mut injections = w.open_table(INJECTIONS_TABLE).map_err(|e| e.to_string())?;
        let mut titles = w.open_table(TITLES_TABLE).map_err(|e| e.to_string())?;
        let mut recalls = w.open_table(RECALLS_TABLE).map_err(|e| e.to_string())?;
        for session in &doomed {
            scrolls
                .remove(session.as_str())
                .map_err(|e| e.to_string())?;
            let chunks = metas
                .get(session.as_str())
                .map_err(|e| e.to_string())?
                .map(|v| {
                    serde_json::from_slice::<SessionMeta>(v.value())
                        .map(|m| m.total_chunks)
                        .unwrap_or(1)
                })
                .unwrap_or(0);
            if chunks == 0 {
                metas.remove(session.as_str()).map_err(|e| e.to_string())?;
                titles.remove(session.as_str()).map_err(|e| e.to_string())?;
            }
            remove_prefix(&mut injections, &shown_prefix(session))?;
            if chunks == 0 {
                remove_prefix(&mut recalls, &shown_prefix(session))?;
            }
        }
    }
    w.commit().map_err(|e| e.to_string())?;
    Ok(doomed.len())
}

/// How long the record of what each message brought up is kept.
pub const KEEP_RECALLS_MS: u64 = 183 * 24 * 3600 * 1000;

/// Removes the records of messages said before `before_ms`. Returns how many there were.
pub fn prune_recalls(db: &Database, before_ms: u64) -> Result<usize, String> {
    let w = db.begin_write().map_err(|e| e.to_string())?;
    let gone: Vec<String> = {
        let mut table = w.open_table(RECALLS_TABLE).map_err(|e| e.to_string())?;
        let old = |key: &str| {
            key.rsplit(':')
                .next()
                .and_then(|at| at.parse::<u64>().ok())
                .is_some_and(|at| at < before_ms)
        };
        let gone = table
            .iter()
            .map_err(|e| e.to_string())?
            .filter_map(|entry| entry.ok().map(|(k, _)| k.value().to_owned()))
            .filter(|k| old(k))
            .collect::<Vec<_>>();
        for key in &gone {
            table.remove(key.as_str()).map_err(|e| e.to_string())?;
        }
        gone
    };
    if gone.is_empty() {
        w.abort().map_err(|e| e.to_string())?;
    } else {
        w.commit().map_err(|e| e.to_string())?;
    }
    Ok(gone.len())
}

/// What `memb inspect session` shows about one scroll. No message text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionState {
    pub cli: String,
    pub messages: usize,
    pub total_chunks: u32,
    pub last_active_ms: u64,
    /// The dedup epoch (see `epoch_of`) and the nodes recalled in it.
    pub dedup_epoch: u32,
    pub injected_node_ids: Vec<u64>,
}

/// The state of session `session_id` (the stored key, such as `cc_<id>`), or `None`.
pub fn session_state(
    db: &Database,
    session_id: &str,
    reset_every_n_chunks: u32,
) -> Result<Option<SessionState>, String> {
    let Some(scroll) = read_scroll(db, session_id)? else {
        return Ok(None);
    };
    let r = db.begin_read().map_err(|e| e.to_string())?;
    let meta = match r.open_table(SESSION_META_TABLE) {
        Ok(t) => t
            .get(session_id)
            .map_err(|e| e.to_string())?
            .map(|v| serde_json::from_slice::<SessionMeta>(v.value()).map_err(|e| e.to_string()))
            .transpose()?,
        Err(redb::TableError::TableDoesNotExist(_)) => None,
        Err(e) => return Err(e.to_string()),
    };
    let (total_chunks, last_active_ms) = meta.map_or((0, scroll.updated_at_ms), |m| {
        (m.total_chunks, m.last_active_ms)
    });
    let shown = shown_nodes(db, session_id, reset_every_n_chunks)?;
    Ok(Some(SessionState {
        cli: scroll.cli,
        messages: scroll.messages.len(),
        total_chunks,
        last_active_ms,
        dedup_epoch: epoch_of(total_chunks, reset_every_n_chunks),
        injected_node_ids: shown.into_keys().collect(),
    }))
}

/// The stretch of a session in which a memory is recalled once. `forget_shown` starts it over when
/// the host compacted the conversation; the number of chunks does where nobody reported that.
fn epoch_of(total_chunks: u32, reset_every_n_chunks: u32) -> u32 {
    total_chunks / reset_every_n_chunks.max(1)
}

/// The memories recall showed in full that are still in the session's context, each with the
/// update time of what was shown: one that changed since is new again.
pub fn shown_nodes(
    db: &Database,
    session_id: &str,
    reset_every_n_chunks: u32,
) -> Result<BTreeMap<u64, u64>, String> {
    let r = db.begin_read().map_err(|e| e.to_string())?;
    let total = match r.open_table(SESSION_META_TABLE) {
        Ok(t) => total_chunks(&t, session_id)?,
        Err(redb::TableError::TableDoesNotExist(_)) => 0,
        Err(e) => return Err(e.to_string()),
    };
    let mut shown = BTreeMap::new();
    let table = match r.open_table(INJECTIONS_TABLE) {
        Ok(t) => t,
        Err(redb::TableError::TableDoesNotExist(_)) => return Ok(shown),
        Err(e) => return Err(e.to_string()),
    };
    let epoch = epoch_of(total, reset_every_n_chunks);
    let prefix = format!("{}{epoch}:", shown_prefix(session_id));
    for entry in table.range(prefix.as_str()..).map_err(|e| e.to_string())? {
        let (key, value) = entry.map_err(|e| e.to_string())?;
        let Some(id) = key.value().strip_prefix(prefix.as_str()) else {
            break;
        };
        if let Ok(id) = id.parse() {
            // Very old entries hold a marker byte instead of a time.
            let at = <[u8; 8]>::try_from(value.value()).map_or(0, u64::from_le_bytes);
            shown.insert(id, at);
        }
    }
    Ok(shown)
}

/// Whether the session was shown this since it began or was last compacted, however long ago:
/// unlike `shown_nodes` a number of chunks changes nothing.
pub fn was_shown(db: &Database, session_id: &str, id: u64) -> Result<bool, String> {
    let r = db.begin_read().map_err(|e| e.to_string())?;
    let table = match r.open_table(INJECTIONS_TABLE) {
        Ok(t) => t,
        Err(redb::TableError::TableDoesNotExist(_)) => return Ok(false),
        Err(e) => return Err(e.to_string()),
    };
    let prefix = shown_prefix(session_id);
    for entry in table.range(prefix.as_str()..).map_err(|e| e.to_string())? {
        let (key, _) = entry.map_err(|e| e.to_string())?;
        let Some(rest) = key.value().strip_prefix(prefix.as_str()) else {
            break;
        };
        // `<epoch>:<id>`; the lines about a project have a word in place of the epoch.
        if rest
            .split_once(':')
            .is_some_and(|(epoch, n)| epoch.parse::<u32>().is_ok() && n.parse() == Ok(id))
        {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Every memory the session was shown since it began or was last compacted, a title in the list about
/// its project included.
pub fn all_shown(db: &Database, session_id: &str) -> Result<BTreeSet<u64>, String> {
    let r = db.begin_read().map_err(|e| e.to_string())?;
    let mut shown = BTreeSet::new();
    let table = match r.open_table(INJECTIONS_TABLE) {
        Ok(t) => t,
        Err(redb::TableError::TableDoesNotExist(_)) => return Ok(shown),
        Err(e) => return Err(e.to_string()),
    };
    let prefix = shown_prefix(session_id);
    for entry in table.range(prefix.as_str()..).map_err(|e| e.to_string())? {
        let (key, _) = entry.map_err(|e| e.to_string())?;
        let Some(rest) = key.value().strip_prefix(prefix.as_str()) else {
            break;
        };
        shown.extend(
            rest.rsplit(':')
                .next()
                .and_then(|id| id.parse::<u64>().ok()),
        );
    }
    Ok(shown)
}

fn total_chunks(
    metas: &impl redb::ReadableTable<&'static str, &'static [u8]>,
    session_id: &str,
) -> Result<u32, String> {
    metas
        .get(session_id)
        .map_err(|e| e.to_string())?
        .map(|v| serde_json::from_slice::<SessionMeta>(v.value()).map_err(|e| e.to_string()))
        .transpose()
        .map(|meta| meta.map_or(0, |m| m.total_chunks))
}

/// Recall showed these memories (id and update time) for the message said at `at_ms`. They count
/// as shown until the session's context starts anew, and the record of the message stays.
pub fn record_recall(
    db: &Database,
    session_id: &str,
    at_ms: u64,
    nodes: &[(u64, u64)],
    reset_every_n_chunks: u32,
) -> Result<(), String> {
    let ids: Vec<u64> = nodes.iter().map(|(id, _)| *id).collect();
    let ids = serde_json::to_vec(&ids).map_err(|e| e.to_string())?;
    let w = db.begin_write().map_err(|e| e.to_string())?;
    {
        let metas = w
            .open_table(SESSION_META_TABLE)
            .map_err(|e| e.to_string())?;
        let total = total_chunks(&metas, session_id)?;
        let prefix = shown_prefix(session_id);
        let mut shown = w.open_table(INJECTIONS_TABLE).map_err(|e| e.to_string())?;
        let epoch = epoch_of(total, reset_every_n_chunks);
        for (id, updated) in nodes {
            let key = format!("{prefix}{epoch}:{id}");
            shown
                .insert(key.as_str(), updated.to_le_bytes().as_slice())
                .map_err(|e| e.to_string())?;
        }
        let mut recalls = w.open_table(RECALLS_TABLE).map_err(|e| e.to_string())?;
        recalls
            .insert(format!("{prefix}{at_ms:014}").as_str(), ids.as_slice())
            .map_err(|e| e.to_string())?;
    }
    w.commit().map_err(|e| e.to_string())
}

/// Which memories recall showed for which message of the session: the time of the message (its
/// `ts_ms`) and the node ids, best first. For the owner's eyes; the curator never gets it.
pub fn recalls(db: &Database, session_id: &str) -> Result<BTreeMap<u64, Vec<u64>>, String> {
    let r = db.begin_read().map_err(|e| e.to_string())?;
    let mut all = BTreeMap::new();
    let table = match r.open_table(RECALLS_TABLE) {
        Ok(t) => t,
        Err(redb::TableError::TableDoesNotExist(_)) => return Ok(all),
        Err(e) => return Err(e.to_string()),
    };
    let prefix = shown_prefix(session_id);
    for entry in table.range(prefix.as_str()..).map_err(|e| e.to_string())? {
        let (key, value) = entry.map_err(|e| e.to_string())?;
        let Some(at) = key.value().strip_prefix(prefix.as_str()) else {
            break;
        };
        if let (Ok(at), Ok(ids)) = (at.parse(), serde_json::from_slice(value.value())) {
            all.insert(at, ids);
        }
    }
    Ok(all)
}

fn shown_prefix(session_id: &str) -> String {
    format!("{}:{session_id}:", session_id.len())
}

/// Of these lines (node id and a stamp of the text) the ones this session was not shown yet, and
/// whether it was shown any before. All of them count as shown from now on.
pub fn new_lines(
    db: &Database,
    session_id: &str,
    lines: &[(u64, u64)],
) -> Result<(Vec<u64>, bool), String> {
    let prefix = format!("{}line:", shown_prefix(session_id));
    let w = db.begin_write().map_err(|e| e.to_string())?;
    let (mut new, mut before) = (Vec::new(), false);
    {
        let mut table = w.open_table(INJECTIONS_TABLE).map_err(|e| e.to_string())?;
        for (id, stamp) in lines {
            let key = format!("{prefix}{id}");
            let stamp = stamp.to_le_bytes();
            let seen = table
                .get(key.as_str())
                .map_err(|e| e.to_string())?
                .map(|v| v.value() == stamp);
            before |= seen.is_some();
            if seen != Some(true) {
                table
                    .insert(key.as_str(), stamp.as_slice())
                    .map_err(|e| e.to_string())?;
                new.push(*id);
            }
        }
    }
    if new.is_empty() {
        w.abort().map_err(|e| e.to_string())?;
    } else {
        w.commit().map_err(|e| e.to_string())?;
    }
    Ok((new, before))
}

/// The session was shown the titles of these memories, in the list about its project.
pub fn record_listed(db: &Database, session_id: &str, ids: &[u64]) -> Result<(), String> {
    let prefix = listed_prefix(session_id);
    let w = db.begin_write().map_err(|e| e.to_string())?;
    {
        let mut table = w.open_table(INJECTIONS_TABLE).map_err(|e| e.to_string())?;
        for id in ids {
            table
                .insert(format!("{prefix}{id}").as_str(), [].as_slice())
                .map_err(|e| e.to_string())?;
        }
    }
    w.commit().map_err(|e| e.to_string())
}

/// The memories whose titles are in the session's context, by id.
pub fn listed(db: &Database, session_id: &str) -> Result<Vec<u64>, String> {
    let r = db.begin_read().map_err(|e| e.to_string())?;
    let mut ids = Vec::new();
    let table = match r.open_table(INJECTIONS_TABLE) {
        Ok(t) => t,
        Err(redb::TableError::TableDoesNotExist(_)) => return Ok(ids),
        Err(e) => return Err(e.to_string()),
    };
    let prefix = listed_prefix(session_id);
    for entry in table.range(prefix.as_str()..).map_err(|e| e.to_string())? {
        let (key, _) = entry.map_err(|e| e.to_string())?;
        let Some(id) = key.value().strip_prefix(prefix.as_str()) else {
            break;
        };
        ids.extend(id.parse::<u64>());
    }
    ids.sort_unstable();
    Ok(ids)
}

fn listed_prefix(session_id: &str) -> String {
    format!("{}listed:", shown_prefix(session_id))
}

fn remove_prefix(
    table: &mut redb::Table<'_, &'static str, &'static [u8]>,
    prefix: &str,
) -> Result<(), String> {
    let keys: Vec<String> = table
        .range(prefix..)
        .map_err(|e| e.to_string())?
        .map_while(|entry| entry.ok().map(|(k, _)| k.value().to_owned()))
        .take_while(|k| k.starts_with(prefix))
        .collect();
    for key in keys {
        table.remove(key.as_str()).map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// The session starts with an empty page, or its host compacted it: what it was shown is gone, so
/// all of it may be shown again.
pub fn forget_shown(db: &Database, session_id: &str) -> Result<(), String> {
    let prefix = shown_prefix(session_id);
    let w = db.begin_write().map_err(|e| e.to_string())?;
    {
        let mut table = w.open_table(INJECTIONS_TABLE).map_err(|e| e.to_string())?;
        remove_prefix(&mut table, &prefix)?;
    }
    w.commit().map_err(|e| e.to_string())
}

pub fn read_chunk(
    db: &Database,
    chunk_id: &str,
    offset: usize,
    limit: usize,
) -> Result<Option<serde_json::Value>, String> {
    let r = db.begin_read().map_err(|e| e.to_string())?;
    let table = r.open_table(CHUNKS_TABLE).map_err(|e| e.to_string())?;
    let Some(raw) = table.get(chunk_id).map_err(|e| e.to_string())? else {
        return Ok(None);
    };
    let chunk: ScrollChunk = serde_json::from_slice(raw.value()).map_err(|e| e.to_string())?;
    let slice: Vec<&ScrollMessage> = chunk
        .messages
        .iter()
        .skip(offset)
        .take(limit.min(50))
        .collect();
    Ok(Some(serde_json::json!({
        "chunk_id": chunk.chunk_id,
        "session_id": chunk.session_id,
        "chunk_index": chunk.chunk_index,
        "total_messages": chunk.messages.len(),
        "offset": offset,
        "summary": chunk.summary,
        "messages": slice
    })))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What the prompt hook does with one memory: is it new to the session? Then it is shown.
    fn should_inject_and_mark_version(
        db: &Database,
        session: &str,
        node: u64,
        reset: u32,
        version: u64,
    ) -> Result<bool, String> {
        let shown = shown_nodes(db, session, reset)?;
        let new = shown.get(&node).is_none_or(|v| *v < version);
        if new {
            record_recall(db, session, 1, &[(node, version)], reset)?;
        }
        Ok(new)
    }

    fn should_inject_and_mark(
        db: &Database,
        session: &str,
        node: u64,
        reset: u32,
    ) -> Result<bool, String> {
        should_inject_and_mark_version(db, session, node, reset, 0)
    }

    #[test]
    fn a_message_keeps_what_it_brought_up_and_a_compaction_lets_it_come_again() {
        let path = std::env::temp_dir().join(format!("memb_scroll_recalls_{}.redb", now_ms()));
        let db = Database::create(&path).unwrap();
        assert!(recalls(&db, "cc_a").unwrap().is_empty());
        assert!(shown_nodes(&db, "cc_a", 7).unwrap().is_empty());
        record_recall(&db, "cc_a", 1000, &[(9, 50), (4, 60)], 7).unwrap();
        record_recall(&db, "cc_a", 2000, &[(5, 70)], 7).unwrap();
        record_recall(&db, "cc_ab", 1000, &[(1, 1)], 7).unwrap();
        new_lines(&db, "cc_a", &[(77, 1)]).unwrap();
        let shown = BTreeMap::from([(4, 60), (5, 70), (9, 50)]);
        assert_eq!(shown_nodes(&db, "cc_a", 7).unwrap(), shown, "no title line");
        let kept = BTreeMap::from([(1000, vec![9, 4]), (2000, vec![5])]);
        assert_eq!(recalls(&db, "cc_a").unwrap(), kept, "best first");
        // An old record goes, whatever its session does; what is on the page stays.
        assert_eq!(prune_recalls(&db, 1000).unwrap(), 0);
        record_recall(&db, "cc_a", 999, &[(8, 1)], 7).unwrap();
        assert_eq!(prune_recalls(&db, 1000).unwrap(), 1);
        assert_eq!(shown_nodes(&db, "cc_a", 7).unwrap().len(), 4);
        record_listed(&db, "cc_a", &[11, 2]).unwrap();
        assert_eq!(listed(&db, "cc_a").unwrap(), [2, 11]);
        assert_eq!(shown_nodes(&db, "cc_a", 7).unwrap().len(), 4);
        assert!(listed(&db, "cc_b").unwrap().is_empty());
        forget_shown(&db, "cc_a").unwrap();
        assert!(listed(&db, "cc_a").unwrap().is_empty());
        assert!(shown_nodes(&db, "cc_a", 7).unwrap().is_empty());
        assert_eq!(recalls(&db, "cc_a").unwrap(), kept, "the record stays");
        assert_eq!(shown_nodes(&db, "cc_ab", 7).unwrap().len(), 1);
        // Without a compaction a number of chunks lets it come again.
        let w = db.begin_write().unwrap();
        {
            let meta = serde_json::to_vec(&SessionMeta {
                total_chunks: 7,
                last_active_ms: 1,
                folder: None,
            });
            let mut table = w.open_table(SESSION_META_TABLE).unwrap();
            table.insert("cc_ab", meta.unwrap().as_slice()).unwrap();
        }
        w.commit().unwrap();
        assert!(shown_nodes(&db, "cc_ab", 7).unwrap().is_empty());
        // What must be said once stays said, until a compaction.
        assert!(was_shown(&db, "cc_ab", 1).unwrap() && !was_shown(&db, "cc_ab", 2).unwrap());
        new_lines(&db, "cc_a", &[(77, 1)]).unwrap();
        for forgotten in [4, 77] {
            assert!(!was_shown(&db, "cc_a", forgotten).unwrap(), "{forgotten}");
        }
        drop(db);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn a_host_notice_recalls_nothing_and_the_persons_words_after_one_do() {
        let notice = "<task-notification> <summary>Background command finished</summary> </task-notification>";
        assert!(is_host_notice(notice) && !should_retrieve_for_prompt(notice));
        assert!(is_host_notice(
            "<agent-message from=\"a1\">done</agent-message>"
        ));
        assert!(!is_host_notice(
            "<agent-messages> is a tag I want to rename </agent-message>"
        ));
        let mine = format!("{notice}\nplease deploy the console now");
        assert!(!is_host_notice(&mine) && should_retrieve_for_prompt(&mine));
        assert!(should_retrieve_for_prompt("commit and push the change"));
        assert!(!should_retrieve_for_prompt("ok, thanks"));
    }

    #[test]
    fn prompt_gate_enforces_the_minimum_length() {
        let least = MIN_PROMPT_CHARS_FOR_RETRIEVAL;
        assert!(!should_retrieve_for_prompt("short prompt"));
        assert!(!should_retrieve_for_prompt(&"a".repeat(least - 1)));
        assert!(should_retrieve_for_prompt(&"a".repeat(least)));
        assert!(!should_retrieve_for_prompt(&format!(
            " {} ",
            "a".repeat(least - 1)
        )));
        assert!(should_retrieve_for_prompt(&"é".repeat(least)));
    }

    #[test]
    fn idle_sweep_leaves_a_scroll_of_14_messages_and_chunks_one_of_15() {
        let path = std::env::temp_dir().join(format!("memb_scroll_idle_floor_{}.redb", now_ms()));
        let db = Database::create(&path).unwrap();
        for i in 0..14 {
            assert!(
                append_message(&db, "small", "cc", Role::User, format!("m{i}"), true)
                    .unwrap()
                    .is_none()
            );
        }
        for i in 0..15 {
            assert!(
                append_message(&db, "big", "cc", Role::User, format!("m{i}"), true)
                    .unwrap()
                    .is_none()
            );
        }
        let later = now_ms() + DEFAULT_IDLE_MS + 1000;
        // Not idle for a day yet: nothing, whatever the size.
        assert!(sweep_idle_scrolls(&db, now_ms(), DEFAULT_IDLE_MS)
            .unwrap()
            .is_empty());
        let swept = sweep_idle_scrolls(&db, later, DEFAULT_IDLE_MS).unwrap();
        assert_eq!(swept.len(), 1);
        assert_eq!(
            (swept[0].session_id.as_str(), swept[0].messages.len()),
            ("big", 15)
        );
        assert_eq!(
            read_scroll(&db, "small").unwrap().unwrap().messages.len(),
            14
        );
        assert_eq!(
            read_scroll(&db, "big").unwrap().unwrap().messages.len(),
            SCROLL_RETAIN_TAIL
        );
        drop(db);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn a_short_chat_is_saved_once_and_never_deleted_unsaved() {
        let path = std::env::temp_dir().join(format!("memb_scroll_short_{}.redb", now_ms()));
        let db = Database::create(&path).unwrap();
        let say = |key: &str, text: &str| {
            append_message(&db, key, "cc", Role::User, text.into(), true).unwrap();
        };
        say("short", "The choir rehearses on Tuesdays now");
        say("thanks", "ok, thanks");
        let day = 24 * 60 * 60 * 1000u64;
        let sweep = |at: u64| sweep_short_scrolls(&db, at, 3 * day, 10).unwrap();
        let start = now_ms();
        assert!(sweep(start + 2 * day).is_empty());
        // Not saved yet, so it is kept however old it is; the empty one goes.
        assert_eq!(
            prune_thin_idle_scrolls(&db, start + 20 * day, 45, 14 * day).unwrap(),
            1
        );
        let saved = sweep(start + 4 * day);
        assert_eq!(saved.len(), 1);
        assert_eq!(saved[0].messages.len(), 1);
        assert!(sweep(start + 4 * day).is_empty(), "saved once");
        // It goes on: only then is there something new to save.
        say("short", "And the summer concert moved to the old town hall");
        let more = sweep(now_ms() + 4 * day);
        assert_eq!((more.len(), more[0].chunk_index), (1, 1));
        assert!(sweep(now_ms() + 4 * day).is_empty());
        assert_eq!(
            prune_thin_idle_scrolls(&db, now_ms() + 20 * day, 45, 14 * day).unwrap(),
            1
        );
        drop(db);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn only_the_thin_scroll_older_than_14_days_is_pruned_and_chunks_and_counters_stay() {
        let path = std::env::temp_dir().join(format!("memb_scroll_prune_{}.redb", now_ms()));
        let db = Database::create(&path).unwrap();
        let day = 24 * 60 * 60 * 1000u64;
        let put = |key: &str, count: usize| {
            for i in 0..count {
                append_message(&db, key, "cc", Role::User, format!("m{i}"), true).unwrap();
            }
        };
        put("cc_thin_old", 5);
        put("cc_thin_young", 5);
        put("cc_thick_old", 45);
        put("cc_thin_old_with_chunks", 9);
        assert!(should_inject_and_mark(&db, "cc_thin_old", 9, 7).unwrap());
        assert!(should_inject_and_mark(&db, "cc_thin_young", 9, 7).unwrap());
        // Pretend a chunk was saved for one session (its counter must survive).
        {
            let w = db.begin_write().unwrap();
            {
                let mut metas = w.open_table(SESSION_META_TABLE).unwrap();
                let meta = serde_json::to_vec(&SessionMeta {
                    total_chunks: 3,
                    last_active_ms: 1,
                    folder: None,
                })
                .unwrap();
                metas
                    .insert("cc_thin_old_with_chunks", meta.as_slice())
                    .unwrap();
            }
            w.commit().unwrap();
        }
        let now = now_ms();
        // Everything was just written: nothing is 14 days old yet.
        assert_eq!(prune_thin_idle_scrolls(&db, now, 45, 14 * day).unwrap(), 0);
        // 15 days later the thin ones are due; the 45-message scroll is not thin.
        let later = now + 15 * day;
        assert_eq!(
            prune_thin_idle_scrolls(&db, later, 45, 14 * day).unwrap(),
            3
        );
        assert!(read_scroll(&db, "cc_thin_old").unwrap().is_none());
        assert!(
            read_scroll(&db, "cc_thin_young").unwrap().is_none(),
            "idle as long as the others here"
        );
        assert!(
            read_scroll(&db, "cc_thick_old").unwrap().is_some(),
            "45 messages is not thin"
        );
        assert!(session_state(&db, "cc_thick_old", 7).unwrap().is_some());
        // The chunk counter of a session that has chunks is kept; one without is gone.
        let r = db.begin_read().unwrap();
        let metas = r.open_table(SESSION_META_TABLE).unwrap();
        assert!(metas.get("cc_thin_old_with_chunks").unwrap().is_some());
        assert!(metas.get("cc_thin_old").unwrap().is_none());
        drop(metas);
        drop(r);
        assert!(recalls(&db, "cc_thin_old").unwrap().is_empty());
        // The pruned session's injection records are gone, so a fresh start is clean.
        assert!(should_inject_and_mark(&db, "cc_thin_old", 9, 7).unwrap());
        drop(db);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn the_evidence_overview_counts_sessions_and_chunks_and_carries_no_text() {
        let path = std::env::temp_dir().join(format!("memb_scroll_overview_{}.redb", now_ms()));
        let db = Database::create(&path).unwrap();
        let empty = evidence_overview(&db, 10, 10).unwrap();
        assert_eq!(empty["totals"]["chunks"], 0);
        let limits = ScrollLimits {
            max_messages: 4,
            retain_tail: 1,
            ..ScrollLimits::default()
        };
        for i in 0..9 {
            append_message_with(
                &db,
                "cc_a",
                "cc",
                Role::User,
                format!("private words {i}"),
                true,
                &limits,
            )
            .unwrap();
        }
        append_message_with(
            &db,
            "cc_b",
            "cc",
            Role::User,
            "one open message".into(),
            true,
            &limits,
        )
        .unwrap();
        let all = evidence_overview(&db, 10, 10).unwrap();
        assert_eq!(all["sessions"].as_array().unwrap().len(), 2);
        let n = all["totals"]["chunks"].as_u64().unwrap();
        assert!(n >= 2, "{all}");
        assert_eq!(all["totals"]["waiting"], n);
        assert!(
            all["chunks"][0]["state"] == "waiting"
                && all["chunks"][0]["messages"].as_u64().unwrap() > 0
        );
        assert!(
            !all.to_string().contains("private words"),
            "no conversation text"
        );
        assert!(stage_chunk_evidence(&db, "chk_cc_a_0000").unwrap());
        let staged = evidence_overview(&db, 10, 10).unwrap();
        assert_eq!(staged["totals"]["staged"], 1, "{staged}");
        let capped = evidence_overview(&db, 1, 1).unwrap();
        assert_eq!(capped["sessions"].as_array().unwrap().len(), 1);
        assert_eq!(capped["chunks"].as_array().unwrap().len(), 1);
        assert_eq!(capped["totals"]["chunks"], n, "totals count every chunk");
        drop(db);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn the_session_openers_name_each_session_in_one_short_line_and_the_overview_gives_counts_per_state(
    ) {
        let path = std::env::temp_dir().join(format!("memb_scroll_openers_{}.redb", now_ms()));
        let db = Database::create(&path).unwrap();
        let limits = ScrollLimits {
            max_messages: 4,
            retain_tail: 1,
            ..ScrollLimits::default()
        };
        let long = format!("Fix   the\nweb page {}", "x".repeat(400));
        append_message_with(
            &db,
            "cc_long",
            "cc",
            Role::Assistant,
            "hello".into(),
            true,
            &limits,
        )
        .unwrap();
        append_message_with(&db, "cc_long", "cc", Role::User, long, true, &limits).unwrap();
        for i in 0..9 {
            append_message_with(
                &db,
                "cc_chunked",
                "cc",
                Role::User,
                format!("words {i}"),
                true,
                &limits,
            )
            .unwrap();
        }
        let o = session_openers(&db, 10).unwrap();
        let list = o["sessions"].as_array().unwrap();
        assert_eq!(list.len(), 2, "{o}");
        let find = |id: &str| list.iter().find(|x| x["session"] == id).unwrap();
        let line = find("cc_long")["opens_with"].as_str().unwrap();
        assert!(line.starts_with("Fix the web page x"), "{line}");
        assert!(
            !line.contains('\n') && line.chars().count() <= 161,
            "one short line: {line}"
        );
        assert!(line.ends_with('…'));
        let capped = session_openers(&db, 1).unwrap();
        assert_eq!(capped["sessions"].as_array().unwrap().len(), 1);
        // The owner's name is kept beside the evidence: no byte the curator reads changes.
        let evidence = |db: &Database| {
            let r = db.begin_read().unwrap();
            let mut all = Vec::new();
            for table in [SCROLLS_TABLE, CHUNKS_TABLE, SESSION_META_TABLE] {
                for row in r.open_table(table).unwrap().iter().unwrap() {
                    let (k, v) = row.unwrap();
                    all.push((k.value().to_string(), v.value().to_vec()));
                }
            }
            all
        };
        let before = evidence(&db);
        set_session_title(&db, "cc_chunked", "  Pier   plans ").unwrap();
        assert_eq!(evidence(&db), before);
        let name = |id: &str| {
            let o = session_openers(&db, 10).unwrap();
            let row = o["sessions"]
                .as_array()
                .unwrap()
                .iter()
                .find(|x| x["session"] == id)
                .cloned();
            row.unwrap()["name"].as_str().unwrap().to_string()
        };
        assert_eq!(name("cc_chunked"), "Pier plans");
        assert_eq!(name("cc_long"), "");
        set_session_title(&db, "cc_chunked", "").unwrap();
        assert_eq!(name("cc_chunked"), "");
        assert!(set_session_title(&db, "cc_nobody", "x").is_err());
        assert!(set_session_title(&db, "cc_long", &"x".repeat(121)).is_err());
        assert!(session_title("a\u{7}b").is_err());
        // The overview stays text-free and counts each session's chunks by state.
        let all = evidence_overview(&db, 10, 10).unwrap();
        assert!(!all.to_string().contains("words 3"));
        let chunked = all["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .find(|x| x["session"] == "cc_chunked")
            .unwrap();
        let st = &chunked["chunk_states"];
        assert_eq!(
            st["waiting"].as_u64().unwrap()
                + st["staged"].as_u64().unwrap()
                + st["curated"].as_u64().unwrap(),
            chunked["chunks"].as_u64().unwrap(),
            "{chunked}"
        );
        drop(db);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn session_state_reports_counts_epoch_and_injected_nodes_without_text() {
        let path = std::env::temp_dir().join(format!("memb_scroll_state_{}.redb", now_ms()));
        let db = Database::create(&path).unwrap();
        assert!(session_state(&db, "cc_none", 7).unwrap().is_none());
        for i in 0..5 {
            append_message(
                &db,
                "cc_s",
                "cc",
                Role::User,
                format!("secret text {i}"),
                true,
            )
            .unwrap();
        }
        assert!(should_inject_and_mark(&db, "cc_s", 42, 7).unwrap());
        assert!(should_inject_and_mark(&db, "cc_s", 7, 7).unwrap());
        assert!(
            should_inject_and_mark(&db, "cc_other", 99, 7).unwrap(),
            "another session's node"
        );
        let state = session_state(&db, "cc_s", 7).unwrap().unwrap();
        assert_eq!(
            (state.messages, state.total_chunks, state.dedup_epoch),
            (5, 0, 0)
        );
        assert_eq!(state.injected_node_ids, vec![7, 42]);
        assert_eq!(state.cli, "cc");
        drop(db);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn slash_commands_never_trigger_retrieval_however_long() {
        assert!(!should_retrieve_for_prompt("/help"));
        let long_command = format!("/review {}", "check the diff carefully ".repeat(8));
        assert!(long_command.chars().count() > 100);
        assert!(!should_retrieve_for_prompt(&long_command));
        assert!(!should_retrieve_for_prompt(&format!(
            "  /compact {}",
            "x".repeat(150)
        )));
        assert!(!should_retrieve_for_prompt(&format!(
            "/my_skill-2 {}",
            "x".repeat(150)
        )));
        // Not commands: a sentence that merely contains a slash, a lone slash, a slash then space.
        assert!(should_retrieve_for_prompt(&format!(
            "how does a/b work {}",
            "x".repeat(100)
        )));
        assert!(should_retrieve_for_prompt(&format!(
            "/ {}",
            "x".repeat(120)
        )));
        assert!(should_retrieve_for_prompt(&format!(
            "what is /help {}",
            "x".repeat(100)
        )));
    }

    #[test]
    fn an_updated_node_is_injected_again_in_the_same_epoch_once_per_update() {
        let path = std::env::temp_dir().join(format!("memb_scroll_reinject_{}.redb", now_ms()));
        let db = Database::create(&path).unwrap();
        assert!(should_inject_and_mark_version(&db, "s1", 7, 7, 100).unwrap());
        assert!(
            !should_inject_and_mark_version(&db, "s1", 7, 7, 100).unwrap(),
            "unchanged: not again"
        );
        assert!(
            should_inject_and_mark_version(&db, "s1", 7, 7, 101).unwrap(),
            "updated: again"
        );
        assert!(
            !should_inject_and_mark_version(&db, "s1", 7, 7, 101).unwrap(),
            "once per update"
        );
        assert!(
            !should_inject_and_mark_version(&db, "s1", 7, 7, 90).unwrap(),
            "an older version never re-injects"
        );
        assert!(
            should_inject_and_mark_version(&db, "s1", 8, 7, 5).unwrap(),
            "another node is independent"
        );
        drop(db);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn custom_limits_change_rollover_retrieval_gate_and_idle_sweep() {
        let p = std::env::temp_dir().join(format!("memb_scroll_limits_{}.redb", now_ms()));
        let db = Database::create(&p).unwrap();
        let limits = ScrollLimits {
            max_messages: 20,
            retain_tail: 4,
            min_prompt_chars: 5,
            dedup_reset_chunks: 3,
        };
        assert!(should_retrieve_for_prompt_with("12345", &limits));
        assert!(!should_retrieve_for_prompt_with("1234", &limits));
        assert!(!should_retrieve_for_prompt("12345")); // the default gate is still 100
        let mut chunks = Vec::new();
        for i in 0..40 {
            if let Some(c) =
                append_message_with(&db, "s", "cc", Role::User, format!("m{i}"), true, &limits)
                    .unwrap()
            {
                chunks.push(c);
            }
        }
        assert_eq!(chunks.len(), 2);
        assert!(chunks.iter().all(|c| c.messages.len() == 20));
        assert_eq!(
            read_scroll(&db, "s").unwrap().unwrap().messages.len(),
            40 - 2 * 16
        );
        // Invalid combinations are rejected instead of misbehaving.
        for bad in [
            ScrollLimits {
                retain_tail: 0,
                ..limits.clone()
            },
            ScrollLimits {
                retain_tail: 20,
                ..limits.clone()
            },
        ] {
            assert!(
                append_message_with(&db, "x", "cc", Role::User, "hi".into(), true, &bad).is_err()
            );
        }
        // Sweep: threshold and retained tail are parameters; 25 messages idle since `old`.
        for i in 0..25 {
            append_message_with(
                &db,
                "idle",
                "cc",
                Role::User,
                format!("i{i}"),
                true,
                &ScrollLimits::default(),
            )
            .unwrap();
        }
        let now = read_scroll(&db, "idle").unwrap().unwrap().updated_at_ms + 10_000;
        assert!(sweep_idle_scrolls_with(&db, now, 5_000, 26, 3)
            .unwrap()
            .is_empty()); // below threshold
        assert!(sweep_idle_scrolls_with(&db, now, 20_000, 25, 3)
            .unwrap()
            .is_empty()); // not idle long enough
        assert!(sweep_idle_scrolls_with(&db, now, 5_000, 3, 3).is_err()); // threshold must exceed the tail
        let swept = sweep_idle_scrolls_with(&db, now, 5_000, 25, 3).unwrap();
        assert_eq!(swept.len(), 1);
        assert_eq!(swept[0].messages.len(), 25);
        assert_eq!(read_scroll(&db, "idle").unwrap().unwrap().messages.len(), 3);
        drop(db);
        std::fs::remove_file(&p).unwrap();
    }

    #[test]
    fn staged_evidence_is_listed_curated_and_expires_after_the_limit() {
        let p = std::env::temp_dir().join(format!("memb_scroll_stage_{}.redb", now_ms()));
        let db = Database::create(&p).unwrap();
        let limits = ScrollLimits {
            max_messages: 10,
            retain_tail: 2,
            min_prompt_chars: 5,
            dedup_reset_chunks: 3,
        };
        let mut ids = Vec::new();
        for i in 0..30 {
            if let Some(c) =
                append_message_with(&db, "s", "cc", Role::User, format!("m{i}"), true, &limits)
                    .unwrap()
            {
                ids.push(c.chunk_id);
            }
        }
        assert_eq!(ids.len(), 3);
        assert!(
            list_staged_chunks(&db, 10).unwrap().is_empty(),
            "nothing is staged yet"
        );
        for id in &ids {
            assert!(stage_chunk_evidence(&db, id).unwrap());
        }
        assert!(
            !stage_chunk_evidence(&db, &ids[0]).unwrap(),
            "staging twice is a no-op"
        );
        assert_eq!(list_staged_chunks(&db, 10).unwrap().len(), 3);
        assert_eq!(list_staged_chunks(&db, 2).unwrap().len(), 2);
        assert!(
            list_uncurated_chunks(&db, 10).unwrap().is_empty(),
            "staged chunks are not offered for staging again"
        );

        // Curating one removes it from staging; the raw chunk stays readable.
        assert_eq!(
            mark_chunks_curated(&db, &[ids[0].clone(), "chk_missing_0000".into()]).unwrap(),
            1
        );
        assert_eq!(list_staged_chunks(&db, 10).unwrap().len(), 2);
        assert!(read_chunk(&db, &ids[0], 0, 1).unwrap().is_some());

        // Expiry: not yet at the limit, then past it. Expired chunks are not offered again.
        let day = 24 * 60 * 60 * 1000;
        let now = now_ms();
        assert_eq!(
            expire_staged_chunks(&db, now + 29 * day, 30 * day).unwrap(),
            0
        );
        assert_eq!(
            expire_staged_chunks(&db, now + 31 * day, 30 * day).unwrap(),
            2
        );
        assert!(list_staged_chunks(&db, 10).unwrap().is_empty());
        assert!(list_uncurated_chunks(&db, 10).unwrap().is_empty());
        assert!(
            read_chunk(&db, &ids[1], 0, 1).unwrap().is_some(),
            "expiry never deletes raw text"
        );
        assert_eq!(
            expire_staged_chunks(&db, now + 60 * day, 30 * day).unwrap(),
            0
        );

        // A legacy staging row (no timestamp) is aged from the chunk's creation time.
        let legacy = {
            let w = db.begin_write().unwrap();
            let id = "chk_legacy_0000";
            {
                let chunk = ScrollChunk {
                    chunk_id: id.into(),
                    session_id: "legacy".into(),
                    chunk_index: 0,
                    messages: vec![],
                    summary: None,
                    created_at_ms: 1_000,
                    curated: false,
                    explicit_signal: None,
                    summary_vec: None,
                };
                let mut chunks = w.open_table(CHUNKS_TABLE).unwrap();
                chunks
                    .insert(id, serde_json::to_vec(&chunk).unwrap().as_slice())
                    .unwrap();
                w.open_table(EVIDENCE_TABLE)
                    .unwrap()
                    .insert(id, b"1".as_slice())
                    .unwrap();
            }
            w.commit().unwrap();
            id
        };
        assert_eq!(list_staged_chunks(&db, 10).unwrap().len(), 1);
        assert_eq!(
            expire_staged_chunks(&db, 1_000 + 31 * day, 30 * day).unwrap(),
            1
        );
        assert!(list_staged_chunks(&db, 10).unwrap().is_empty());
        let _ = legacy;
        drop(db);
        std::fs::remove_file(&p).unwrap();
    }

    #[test]
    fn summaries_and_vectors_are_stored_once_and_old_chunks_still_read() {
        let p = std::env::temp_dir().join(format!("memb_scroll_sum_{}.redb", now_ms()));
        let db = Database::create(&p).unwrap();
        let limits = ScrollLimits {
            max_messages: 10,
            retain_tail: 2,
            min_prompt_chars: 5,
            dedup_reset_chunks: 3,
        };
        for i in 0..10 {
            append_message_with(&db, "s", "cc", Role::User, format!("m{i}"), true, &limits)
                .unwrap();
        }
        // A chunk written by an older build has none of the new fields.
        {
            let w = db.begin_write().unwrap();
            {
                let mut t = w.open_table(CHUNKS_TABLE).unwrap();
                let old = r#"{"chunk_id":"chk_old_0000","session_id":"old","chunk_index":0,"messages":[],"summary":null,"created_at_ms":5,"curated":false}"#;
                t.insert("chk_old_0000", old.as_bytes()).unwrap();
            }
            w.commit().unwrap();
        }
        assert_eq!(list_unsummarized_chunks(&db, 10).unwrap().len(), 2);
        assert!(list_unembedded_chunks(&db, 10).unwrap().is_empty());
        assert!(set_chunk_summary(&db, "chk_s_0000", "- a bullet", true).unwrap());
        assert!(
            !set_chunk_summary(&db, "chk_s_0000", "- another", false).unwrap(),
            "a summary is written once"
        );
        let unsummarized = list_unsummarized_chunks(&db, 10).unwrap();
        assert_eq!(unsummarized.len(), 1);
        assert_eq!(unsummarized[0].chunk_id, "chk_old_0000");
        assert_eq!(list_unembedded_chunks(&db, 10).unwrap().len(), 1);
        let v = ChunkVec {
            model: "m1".into(),
            scale: 0.5,
            data: vec![1, -2, 3],
        };
        assert!(
            !set_chunk_vector(&db, "chk_old_0000", v.clone()).unwrap(),
            "no vector without a summary"
        );
        assert!(set_chunk_vector(&db, "chk_s_0000", v.clone()).unwrap());
        assert!(!set_chunk_vector(
            &db,
            "chk_s_0000",
            ChunkVec {
                model: "m2".into(),
                ..v.clone()
            }
        )
        .unwrap());
        assert!(list_unembedded_chunks(&db, 10).unwrap().is_empty());
        assert!(set_chunk_summary(&db, "chk_missing_0000", "x", false).is_err());
        let r = db.begin_read().unwrap();
        let t = r.open_table(CHUNKS_TABLE).unwrap();
        let c: ScrollChunk =
            serde_json::from_slice(t.get("chk_s_0000").unwrap().unwrap().value()).unwrap();
        assert_eq!(
            (c.summary.as_deref(), c.explicit_signal, c.summary_vec),
            (Some("- a bullet"), Some(true), Some(v))
        );
        drop(t);
        drop(r);
        drop(db);
        std::fs::remove_file(&p).unwrap();
    }

    /// Every message once, in order, beside what a chunk repeats of the one before it.
    #[test]
    fn a_chunk_ends_before_it_is_too_long_and_nothing_is_lost() {
        let say = |i: usize, bytes: usize| ScrollMessage {
            role: Role::User,
            content: format!("{i:04}{}", "x".repeat(bytes)),
            ts_ms: i as u64,
        };
        let size = |c: &[ScrollMessage]| c.iter().map(weight).sum::<usize>();
        let whole = |parts: &[Vec<ScrollMessage>], rest: &[ScrollMessage], n: usize| {
            let mut next = 0;
            for m in parts.iter().flatten().chain(rest) {
                assert!(m.ts_ms <= next, "{next} is missing");
                next = next.max(m.ts_ms + 1);
            }
            assert_eq!(next, n as u64);
        };
        // As it was before chunks had a size: a long chat, cut up at once.
        let sizes = [300, 9_000, 40, 16_000, 2_000, 700, 15_900, 16_000, 5, 1_200];
        let mut chat: Vec<_> = (0..200).map(|i| say(i, sizes[i % 10])).collect();
        let parts = take_chunks(&mut chat, 90, 10, false);
        whole(&parts, &chat, 200);
        assert!(parts.len() > 30);
        for p in &parts {
            assert!(size(p) <= MOST_CHUNK_BYTES && p.len() <= 90);
        }
        // The chat goes on from there message by message, and an idle one is saved to its end.
        let again = take_chunks(&mut chat, 90, 10, false);
        assert!(again.is_empty(), "less than a chunk stays");
        let last = take_chunks(&mut chat, usize::MAX, 10, true);
        assert_eq!(last.len(), 1);
        assert_eq!(last[0].last().unwrap().ts_ms, 199);
        // A message longer than a chunk is one alone, the first and the last too.
        let mut chat = vec![say(0, 50_000), say(1, 10), say(2, 50_000), say(3, 50_000)];
        let parts = take_chunks(&mut chat, 30, 4, true);
        whole(&parts, &chat, 4);
        assert_eq!(
            parts.iter().filter(|p| size(p) > MOST_CHUNK_BYTES).count(),
            3
        );
        assert!(take_chunks(&mut Vec::new(), 30, 4, true).is_empty());
        // A summary the agent wrote counts for the part of it that is read.
        let retold = ScrollMessage {
            content: format!("{COMPACTED}{}", "x".repeat(60_000)),
            ..say(0, 0)
        };
        assert!(weight(&retold) < 3_100);
    }

    #[test]
    fn rollover_at_30_retains_the_last_4_and_resets_dedup_after_7_chunks() {
        let p = std::env::temp_dir().join(format!("memb_scroll_{}.redb", now_ms()));
        let db = Database::create(&p).unwrap();
        let mut chunks = 0;
        assert!(append_message(&db, "s1", "cc", Role::User, "disabled".into(), false).is_err());
        assert!(should_inject_and_mark(&db, "s1", 42, 7).unwrap());
        for i in 0..186 {
            let emitted =
                append_message(&db, "s1", "cc", Role::User, format!("msg {i}"), true).unwrap();
            if let Some(chunk) = emitted {
                chunks += 1;
                assert_eq!(chunk.messages.len(), 30);
                if chunks < 7 {
                    assert!(!should_inject_and_mark(&db, "s1", 42, 7).unwrap());
                }
            }
            if i == 28 {
                assert_eq!(chunks, 0);
            }
        }
        assert_eq!(chunks, 7);
        assert!(should_inject_and_mark(&db, "s1", 42, 7).unwrap());
        assert!(!should_inject_and_mark(&db, "s1", 42, 7).unwrap());
        let page = read_chunk(&db, "chk_s1_0000", 25, 100).unwrap().unwrap();
        assert_eq!(page["messages"].as_array().unwrap().len(), 5);
        let r = db.begin_read().unwrap();
        let table = r.open_table(SCROLLS_TABLE).unwrap();
        let raw = table.get("s1").unwrap().unwrap();
        let scroll: ChatScroll = serde_json::from_slice(raw.value()).unwrap();
        assert_eq!(scroll.messages.len(), 4);
        assert_eq!(scroll.messages[0].content, "msg 182");
        drop(raw);
        drop(table);
        drop(r);
        drop(db);
        std::fs::remove_file(&p).unwrap();
    }
}
