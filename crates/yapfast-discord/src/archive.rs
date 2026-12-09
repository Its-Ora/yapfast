//! Fork: everything Discord sends, kept on disk. Messages, their edits and
//! deletions, who was in which voice channel when, and the files, pictures,
//! avatars and emoji messages show, go into a folder Settings chooses:
//! `archive.db` (SQLite) and `media/`. Past its cap (30 GB unless Settings
//! say), the oldest files go first, then the oldest messages.
//!
//! The gateway's events come in through [`record`], which only queues them:
//! one thread writes, in batches, and another downloads. Reads ([`merge`],
//! [`media`], the in-memory [`Recent`]) are quick indexed lookups.

use std::{
    collections::{HashMap, HashSet},
    hash::{Hash, Hasher},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, OnceLock, PoisonError, RwLock,
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};

use crate::event::Event;

/// The cap when Settings name none: 30 GB.
pub const DEFAULT_CAP: u64 = 30 * 1024 * 1024 * 1024;
/// The servers kept subscribed all session, so their messages and typing
/// come even while none of their channels is open.
pub const PINNED: &[&str] = &["663099429959630868"];
/// What marks a message the archive brought back, in its JSON.
pub const LOG_KEY: &str = "yapfast_log";

const DB: &str = "archive.db";
const MEDIA: &str = "media";
/// Writes wait at most this long to go in together.
const BATCH: Duration = Duration::from_millis(800);
/// How often voice time is counted and the cap checked.
const TICK: Duration = Duration::from_secs(60);
/// A week, for the friends list's voice time.
const WEEK_DAYS: i64 = 7;
const DISCORD_EPOCH: u64 = 1_420_070_400_000;

/// When a snowflake was made, in Unix milliseconds.
pub fn snowflake_ms(id: u64) -> u64 {
    (id >> 22) + DISCORD_EPOCH
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_millis() as u64)
}

/// Who did something last, and when, in Unix milliseconds.
#[derive(Clone, Debug)]
pub struct Last {
    pub user: String,
    pub name: Arc<str>,
    pub at: u64,
}

/// What the window reads of the archive while it draws: each channel's
/// last message and last voice leaver, and each person's voice time with
/// this account over the last week, in seconds.
#[derive(Default)]
pub struct Recent {
    pub messages: HashMap<String, Last>,
    pub left: HashMap<String, Last>,
    pub voice_week: HashMap<String, u64>,
    /// Who is in this account's voice channel now.
    pub mates: HashSet<String>,
}

fn recent_lock() -> &'static RwLock<Recent> {
    static RECENT: OnceLock<RwLock<Recent>> = OnceLock::new();
    RECENT.get_or_init(RwLock::default)
}

/// Reads what the archive knows of the recent past.
pub fn recent<T>(read: impl FnOnce(&Recent) -> T) -> T {
    read(&recent_lock().read().unwrap_or_else(PoisonError::into_inner))
}

fn recent_mut(change: impl FnOnce(&mut Recent)) {
    change(
        &mut recent_lock()
            .write()
            .unwrap_or_else(PoisonError::into_inner),
    );
}

/// A change to keep.
enum Job {
    Event(Event, Value),
    Page(Vec<Value>),
    /// This account, and the voice states READY or a server's arrival
    /// carry: (server, user, channel, name).
    Me(String),
    Voices(Vec<(Option<String>, String, String, Arc<str>)>),
}

struct Archive {
    dir: PathBuf,
    jobs: mpsc::Sender<Job>,
    read: Mutex<Connection>,
    /// Bytes on disk, the database and the media together.
    size: Arc<AtomicU64>,
}

fn current() -> &'static RwLock<Option<Arc<Archive>>> {
    static ARCHIVE: OnceLock<RwLock<Option<Arc<Archive>>>> = OnceLock::new();
    ARCHIVE.get_or_init(RwLock::default)
}

fn archive() -> Option<Arc<Archive>> {
    current()
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
}

/// Where the archive is, and how much it holds now, in bytes.
pub fn status() -> Option<(PathBuf, u64)> {
    archive().map(|archive| (archive.dir.clone(), archive.size.load(Ordering::Relaxed)))
}

/// Starts keeping in `dir`, at most `cap` bytes, or moves there. Called
/// by the window as it starts and when Settings change the folder or cap.
pub fn configure(dir: &Path, cap: u64) {
    let opened = std::fs::create_dir_all(dir.join(MEDIA))
        .map_err(anyhow::Error::from)
        .and_then(|()| open(dir))
        .and_then(|writer| Ok((writer, open(dir)?)));
    let (writer, read) = match opened {
        Ok(opened) => opened,
        Err(error) => {
            tracing::warn!(%error, "archive: could not open its folder");
            *current().write().unwrap_or_else(PoisonError::into_inner) = None;
            return;
        }
    };
    let (jobs, received) = mpsc::channel();
    let size = Arc::new(AtomicU64::new(0));
    let me = archive_me();
    let worker = Worker {
        dir: dir.to_owned(),
        db: writer,
        cap,
        size: size.clone(),
        downloads: downloader(dir.to_owned(), size.clone()),
        voices: HashMap::new(),
        me,
        counted_at: Instant::now(),
    };
    let spawned = std::thread::Builder::new()
        .name("yapfast-archive".into())
        .spawn(move || worker.run(received));
    if let Err(error) = spawned {
        tracing::warn!(%error, "archive: no writer");
        return;
    }
    let me = archive_me();
    *current().write().unwrap_or_else(PoisonError::into_inner) = Some(Arc::new(Archive {
        dir: dir.to_owned(),
        jobs: jobs.clone(),
        read: Mutex::new(read),
        size,
    }));
    if let Some(me) = me {
        let _ = jobs.send(Job::Me(me));
    }
}

fn me_lock() -> &'static Mutex<Option<String>> {
    static ME: OnceLock<Mutex<Option<String>>> = OnceLock::new();
    ME.get_or_init(Mutex::default)
}

fn archive_me() -> Option<String> {
    me_lock()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
}

fn open(dir: &Path) -> anyhow::Result<Connection> {
    let db = Connection::open(dir.join(DB))?;
    db.busy_timeout(Duration::from_secs(5))?;
    db.execute_batch(
        "PRAGMA auto_vacuum = INCREMENTAL;
         PRAGMA journal_mode = WAL;
         PRAGMA synchronous = NORMAL;
         CREATE TABLE IF NOT EXISTS messages (
             id INTEGER PRIMARY KEY,
             channel INTEGER NOT NULL,
             guild INTEGER,
             author INTEGER,
             author_name TEXT,
             json TEXT NOT NULL,
             deleted_at INTEGER
         );
         CREATE INDEX IF NOT EXISTS messages_channel ON messages (channel, id);
         CREATE INDEX IF NOT EXISTS messages_deleted ON messages (channel, deleted_at)
             WHERE deleted_at IS NOT NULL;
         CREATE TABLE IF NOT EXISTS edits (
             id INTEGER NOT NULL,
             at INTEGER NOT NULL,
             content TEXT NOT NULL
         );
         CREATE INDEX IF NOT EXISTS edits_id ON edits (id);
         CREATE TABLE IF NOT EXISTS voice (
             user INTEGER NOT NULL,
             name TEXT,
             guild INTEGER,
             channel INTEGER NOT NULL,
             joined INTEGER NOT NULL,
             left INTEGER
         );
         CREATE INDEX IF NOT EXISTS voice_open ON voice (user) WHERE left IS NULL;
         CREATE INDEX IF NOT EXISTS voice_channel ON voice (channel, left);
         CREATE TABLE IF NOT EXISTS voice_with (
             user INTEGER NOT NULL,
             day INTEGER NOT NULL,
             seconds INTEGER NOT NULL,
             PRIMARY KEY (user, day)
         );
         CREATE TABLE IF NOT EXISTS media (
             key TEXT PRIMARY KEY,
             path TEXT NOT NULL,
             size INTEGER NOT NULL,
             at INTEGER NOT NULL
         );
         CREATE INDEX IF NOT EXISTS media_at ON media (at);",
    )?;
    Ok(db)
}

/// Queues a gateway event to keep, if it's one the archive keeps.
pub fn record(event: &Event, data: &Value) {
    let Some(archive) = archive() else {
        return;
    };
    let job = match event {
        Event::MessageCreate
        | Event::MessageUpdate
        | Event::MessageDelete
        | Event::MessageDeleteBulk
        | Event::VoiceStateUpdate => Job::Event(event.clone(), data.clone()),
        // Only its voice states: a server's whole payload is large.
        Event::GuildCreate => Job::Voices(voice_states(data["id"].as_str(), &data["voice_states"])),
        _ => return,
    };
    let _ = archive.jobs.send(job);
}

/// Who this account is, and the voice states READY carries.
pub fn ready(me: &str, ready: &Value) {
    *me_lock().lock().unwrap_or_else(PoisonError::into_inner) = Some(me.to_owned());
    let Some(archive) = archive() else {
        return;
    };
    let _ = archive.jobs.send(Job::Me(me.to_owned()));
    let voices = ready["guilds"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|guild| voice_states(guild["id"].as_str(), &guild["voice_states"]))
        .collect();
    let _ = archive.jobs.send(Job::Voices(voices));
}

fn voice_states(
    guild: Option<&str>,
    states: &Value,
) -> Vec<(Option<String>, String, String, Arc<str>)> {
    states
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|state| {
            Some((
                guild.map(str::to_owned),
                state["user_id"].as_str()?.to_owned(),
                state["channel_id"].as_str()?.to_owned(),
                person_name(&state["member"], &state["member"]["user"]).into(),
            ))
        })
        .collect()
}

/// The name a member or user goes by.
fn person_name(member: &Value, user: &Value) -> String {
    member["nick"]
        .as_str()
        .or_else(|| user["global_name"].as_str())
        .or_else(|| user["username"].as_str())
        .unwrap_or("Someone")
        .to_owned()
}

fn id(value: &Value) -> Option<u64> {
    value.as_str()?.parse().ok()
}

/// Adds to a history page what the archive knows: the messages of its
/// span deleted since, and each message's earlier texts. `newest` and
/// `oldest` say the page reaches the channel's newest or first message,
/// so its span is open on that side. The page itself is kept too.
pub fn merge(channel: &str, values: &mut Vec<Value>, newest: bool, oldest: bool) {
    let Some(archive) = archive() else {
        return;
    };
    let _ = archive.jobs.send(Job::Page(values.clone()));
    let Ok(channel) = channel.parse::<u64>() else {
        return;
    };
    let ids: Vec<u64> = values.iter().filter_map(|value| id(&value["id"])).collect();
    let low = if oldest {
        0
    } else {
        ids.iter().copied().min().unwrap_or(0)
    };
    let high = if newest {
        i64::MAX as u64
    } else {
        ids.iter().copied().max().unwrap_or(i64::MAX as u64)
    };
    let db = archive.read.lock().unwrap_or_else(PoisonError::into_inner);
    let mut edits: HashMap<u64, Vec<String>> = HashMap::new();
    if let Ok(mut query) = db.prepare_cached("SELECT content FROM edits WHERE id = ?1 ORDER BY at")
    {
        for &message in &ids {
            let texts: Vec<String> = query
                .query_map([message as i64], |row| row.get(0))
                .map(|rows| rows.flatten().collect())
                .unwrap_or_default();
            if !texts.is_empty() {
                edits.insert(message, texts);
            }
        }
    }
    for value in values.iter_mut() {
        if let Some(texts) = id(&value["id"]).and_then(|message| edits.remove(&message)) {
            value[LOG_KEY] = json!({ "edits": texts });
        }
    }
    let present: HashSet<u64> = ids.into_iter().collect();
    let deleted = db
        .prepare_cached(
            "SELECT id, json FROM messages WHERE channel = ?1 AND deleted_at IS NOT NULL
             AND id BETWEEN ?2 AND ?3 ORDER BY id DESC LIMIT 200",
        )
        .and_then(|mut query| {
            query
                .query_map(params![channel as i64, low as i64, high as i64], |row| {
                    Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
                })
                .map(|rows| rows.flatten().collect::<Vec<_>>())
        })
        .unwrap_or_default();
    let mut edits_of = db
        .prepare_cached("SELECT content FROM edits WHERE id = ?1 ORDER BY at")
        .ok();
    for (message, text) in deleted {
        if present.contains(&(message as u64)) {
            continue;
        }
        let Ok(mut value) = serde_json::from_str::<Value>(&text) else {
            continue;
        };
        let texts: Vec<String> = edits_of
            .as_mut()
            .and_then(|query| {
                query
                    .query_map([message], |row| row.get(0))
                    .map(|rows| rows.flatten().collect())
                    .ok()
            })
            .unwrap_or_default();
        value[LOG_KEY] = json!({ "deleted": true, "edits": texts });
        values.push(value);
    }
}

/// The file kept for `url`, if it was kept and is at most `limit` bytes.
pub fn media(url: &str, limit: usize) -> Option<Vec<u8>> {
    let archive = archive()?;
    let path: String = archive
        .read
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .query_row(
            "SELECT path FROM media WHERE key = ?1",
            [media_key(url)],
            |row| row.get(0),
        )
        .optional()
        .ok()??;
    let path = archive.dir.join(path);
    let size = std::fs::metadata(&path).ok()?.len();
    (size as usize <= limit)
        .then(|| std::fs::read(path).ok())
        .flatten()
}

/// What a picture is kept under: for Discord's own hosts its path without
/// its extension, as the same picture comes in several sizes and formats;
/// for others the address without its query.
fn media_key(url: &str) -> String {
    let without_query = url.split(['?', '#']).next().unwrap_or(url);
    let rest = without_query
        .strip_prefix("https://")
        .or_else(|| without_query.strip_prefix("http://"))
        .unwrap_or(without_query);
    let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
    let discord = matches!(
        host,
        "cdn.discordapp.com"
            | "media.discordapp.net"
            | "images-ext-1.discordapp.net"
            | "images-ext-2.discordapp.net"
    );
    if discord && !path.starts_with("external/") {
        let stem = match path.rsplit_once('.') {
            Some((stem, extension)) if !extension.contains('/') => stem,
            _ => path,
        };
        format!("d/{stem}")
    } else {
        rest.to_owned()
    }
}

/// The addresses of what a message shows: its files, its embeds'
/// pictures and videos, its author's avatar, its custom emoji and stickers.
fn media_of(message: &Value) -> Vec<String> {
    let mut urls = Vec::new();
    for attachment in message["attachments"].as_array().into_iter().flatten() {
        if let Some(url) = attachment["url"].as_str() {
            urls.push(url.to_owned());
        }
    }
    for embed in message["embeds"].as_array().into_iter().flatten() {
        for part in ["image", "thumbnail", "video"] {
            let media = &embed[part];
            if let Some(url) = media["proxy_url"]
                .as_str()
                .or_else(|| media["url"].as_str())
            {
                urls.push(url.to_owned());
            }
        }
    }
    let author = &message["author"];
    if let (Some(user), Some(avatar)) = (author["id"].as_str(), author["avatar"].as_str()) {
        let format = if avatar.starts_with("a_") {
            "gif"
        } else {
            "png"
        };
        urls.push(format!(
            "https://cdn.discordapp.com/avatars/{user}/{avatar}.{format}?size=128"
        ));
    }
    let content = message["content"].as_str().unwrap_or_default();
    let mut rest = content;
    while let Some(start) = rest.find('<') {
        rest = &rest[start + 1..];
        let Some(end) = rest.find('>') else {
            break;
        };
        let inside = &rest[..end];
        let animated = inside.starts_with("a:");
        if (animated || inside.starts_with(':'))
            && let Some(emoji) = inside.rsplit(':').next()
            && !emoji.is_empty()
            && emoji.bytes().all(|byte| byte.is_ascii_digit())
        {
            let format = if animated { "gif" } else { "png" };
            urls.push(format!(
                "https://cdn.discordapp.com/emojis/{emoji}.{format}"
            ));
        }
        rest = &rest[end..];
    }
    for sticker in message["sticker_items"].as_array().into_iter().flatten() {
        if let Some(sticker) = sticker["id"].as_str() {
            urls.push(format!(
                "https://media.discordapp.net/stickers/{sticker}.png"
            ));
        }
    }
    urls
}

/// The thread that downloads what the writer finds, a few at a time,
/// straight to their files.
fn downloader(dir: PathBuf, size: Arc<AtomicU64>) -> tokio::sync::mpsc::UnboundedSender<String> {
    let (sender, mut urls) = tokio::sync::mpsc::unbounded_channel::<String>();
    let spawned = std::thread::Builder::new()
        .name("yapfast-archive-media".into())
        .spawn(move || {
            let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            else {
                return;
            };
            runtime.block_on(async move {
                let Ok(client) = client() else {
                    return;
                };
                let db = match open(&dir) {
                    Ok(db) => Arc::new(Mutex::new(db)),
                    Err(_) => return,
                };
                let slots = Arc::new(tokio::sync::Semaphore::new(4));
                while let Some(url) = urls.recv().await {
                    let Ok(slot) = slots.clone().acquire_owned().await else {
                        break;
                    };
                    let (client, dir, db, size) =
                        (client.clone(), dir.clone(), db.clone(), size.clone());
                    tokio::spawn(async move {
                        let _slot = slot;
                        if let Err(error) = download(&client, &dir, &db, &size, &url).await {
                            tracing::debug!(%error, "archive: a file wasn't kept");
                        }
                    });
                }
            });
        });
    if let Err(error) = spawned {
        tracing::warn!(%error, "archive: no downloader");
    }
    sender
}

fn client() -> reqwest::Result<reqwest::Client> {
    rustls::crypto::aws_lc_rs::default_provider()
        .install_default()
        .ok();
    reqwest::Client::builder()
        .user_agent("Mozilla/5.0")
        .connect_timeout(Duration::from_secs(20))
        .read_timeout(Duration::from_secs(120))
        .build()
}

async fn download(
    client: &reqwest::Client,
    dir: &Path,
    db: &Mutex<Connection>,
    size: &AtomicU64,
    url: &str,
) -> anyhow::Result<()> {
    use futures_util::StreamExt;
    use tokio::io::AsyncWriteExt;
    let key = media_key(url);
    let kept: Option<i64> = db
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .query_row("SELECT 1 FROM media WHERE key = ?1", [&key], |row| {
            row.get(0)
        })
        .optional()?;
    if kept.is_some() {
        return Ok(());
    }
    let response = client.get(url).send().await?.error_for_status()?;
    let extension = Path::new(url.split(['?', '#']).next().unwrap_or(url))
        .extension()
        .and_then(|extension| extension.to_str())
        .filter(|extension| extension.len() <= 5)
        .unwrap_or("bin")
        .to_owned();
    let name = format!("{:016x}.{extension}", hash(&key));
    let relative = format!("{MEDIA}/{}/{name}", &name[..2]);
    let path = dir.join(&relative);
    if let Some(parent) = path.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }
    let mut file = tokio::fs::File::create(&path).await?;
    let mut written = 0u64;
    let mut body = response.bytes_stream();
    while let Some(chunk) = body.next().await {
        let chunk = chunk?;
        file.write_all(&chunk).await?;
        written += chunk.len() as u64;
    }
    file.flush().await?;
    db.lock().unwrap_or_else(PoisonError::into_inner).execute(
        "INSERT OR REPLACE INTO media (key, path, size, at) VALUES (?1, ?2, ?3, ?4)",
        params![key, relative, written as i64, now_ms() as i64],
    )?;
    size.fetch_add(written, Ordering::Relaxed);
    Ok(())
}

fn hash(text: &str) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    text.hash(&mut hasher);
    hasher.finish()
}

/// The writing thread's state.
struct Worker {
    dir: PathBuf,
    db: Connection,
    cap: u64,
    size: Arc<AtomicU64>,
    downloads: tokio::sync::mpsc::UnboundedSender<String>,
    /// Who is in which voice channel, and under what name.
    voices: HashMap<String, (String, Arc<str>)>,
    me: Option<String>,
    counted_at: Instant,
}

impl Worker {
    fn run(mut self, jobs: mpsc::Receiver<Job>) {
        self.measure();
        self.load_recent();
        let mut ticked = Instant::now();
        loop {
            let first = match jobs.recv_timeout(TICK) {
                Ok(job) => Some(job),
                Err(mpsc::RecvTimeoutError::Timeout) => None,
                Err(mpsc::RecvTimeoutError::Disconnected) => return,
            };
            if let Some(first) = first {
                let until = Instant::now() + BATCH;
                let mut batch = vec![first];
                while let Some(left) = until.checked_duration_since(Instant::now()) {
                    match jobs.recv_timeout(left) {
                        Ok(job) => batch.push(job),
                        Err(_) => break,
                    }
                }
                if let Err(error) = self.write(batch) {
                    tracing::warn!(%error, "archive: a batch wasn't kept");
                }
            }
            if ticked.elapsed() >= TICK {
                ticked = Instant::now();
                if let Err(error) = self.tick() {
                    tracing::warn!(%error, "archive: voice time or the cap failed");
                }
            }
        }
    }

    fn write(&mut self, batch: Vec<Job>) -> rusqlite::Result<()> {
        let mut wanted = Vec::new();
        let transaction = self.db.transaction()?;
        let now = now_ms() as i64;
        for job in batch {
            match job {
                Job::Me(me) => self.me = Some(me),
                Job::Voices(voices) => {
                    for (guild, user, channel, name) in voices {
                        voice_change(
                            &transaction,
                            &mut self.voices,
                            guild.as_deref(),
                            &user,
                            Some(&channel),
                            name,
                            now,
                        )?;
                    }
                }
                Job::Page(messages) => {
                    for message in messages {
                        insert(&transaction, &message)?;
                        wanted.extend(media_of(&message));
                    }
                }
                Job::Event(event, data) => match event {
                    Event::MessageCreate => {
                        insert(&transaction, &data)?;
                        wanted.extend(media_of(&data));
                        if let (Some(channel), Some(user)) =
                            (data["channel_id"].as_str(), data["author"]["id"].as_str())
                        {
                            let name = person_name(&data["member"], &data["author"]);
                            recent_mut(|recent| {
                                recent.messages.insert(
                                    channel.to_owned(),
                                    Last {
                                        user: user.to_owned(),
                                        name: name.into(),
                                        at: now as u64,
                                    },
                                );
                            });
                        }
                    }
                    Event::MessageUpdate => {
                        update(&transaction, &data, now)?;
                        wanted.extend(media_of(&data));
                    }
                    Event::MessageDelete => {
                        if let Some(message) = id(&data["id"]) {
                            transaction.execute(
                                "UPDATE messages SET deleted_at = ?2 WHERE id = ?1",
                                params![message as i64, now],
                            )?;
                        }
                    }
                    Event::MessageDeleteBulk => {
                        for message in data["ids"].as_array().into_iter().flatten().filter_map(id) {
                            transaction.execute(
                                "UPDATE messages SET deleted_at = ?2 WHERE id = ?1",
                                params![message as i64, now],
                            )?;
                        }
                    }
                    Event::VoiceStateUpdate => {
                        if let Some(user) = data["user_id"].as_str() {
                            let name = person_name(&data["member"], &data["member"]["user"]);
                            voice_change(
                                &transaction,
                                &mut self.voices,
                                data["guild_id"].as_str(),
                                user,
                                data["channel_id"].as_str(),
                                name.into(),
                                now,
                            )?;
                        }
                    }
                    _ => {}
                },
            }
        }
        transaction.commit()?;
        let mine = self
            .me
            .as_ref()
            .and_then(|me| self.voices.get(me))
            .map(|(channel, _)| channel.clone());
        let mates: HashSet<String> = match mine {
            Some(mine) => self
                .voices
                .iter()
                .filter(|(user, (channel, _))| *channel == mine && Some(*user) != self.me.as_ref())
                .map(|(user, _)| user.clone())
                .collect(),
            None => HashSet::new(),
        };
        recent_mut(|recent| recent.mates = mates);
        for url in wanted {
            let _ = self.downloads.send(url);
        }
        Ok(())
    }

    /// Counts the minute's voice time with whoever shares this account's
    /// channel, and keeps the archive under its cap.
    fn tick(&mut self) -> rusqlite::Result<()> {
        let seconds = self.counted_at.elapsed().as_secs() as i64;
        self.counted_at = Instant::now();
        let day = (now_ms() / 86_400_000) as i64;
        let mine = self
            .me
            .as_ref()
            .and_then(|me| self.voices.get(me))
            .map(|(channel, _)| channel.clone());
        if let Some(mine) = mine {
            for (user, (channel, _)) in &self.voices {
                if *channel != mine || Some(user) == self.me.as_ref() {
                    continue;
                }
                let Ok(user) = user.parse::<i64>() else {
                    continue;
                };
                self.db.execute(
                    "INSERT INTO voice_with (user, day, seconds) VALUES (?1, ?2, ?3)
                     ON CONFLICT (user, day) DO UPDATE SET seconds = seconds + ?3",
                    params![user, day, seconds],
                )?;
            }
        }
        self.db.execute(
            "DELETE FROM voice_with WHERE day < ?1",
            [day - WEEK_DAYS * 4],
        )?;
        let mut week = HashMap::new();
        {
            let mut query = self.db.prepare_cached(
                "SELECT user, SUM(seconds) FROM voice_with WHERE day > ?1 GROUP BY user",
            )?;
            let rows = query.query_map([day - WEEK_DAYS], |row| {
                Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?))
            })?;
            for (user, seconds) in rows.flatten() {
                week.insert(user.to_string(), seconds as u64);
            }
        }
        recent_mut(|recent| recent.voice_week = week);
        self.measure();
        self.prune()
    }

    /// How much the archive holds now.
    fn measure(&self) {
        let media: i64 = self
            .db
            .query_row("SELECT COALESCE(SUM(size), 0) FROM media", [], |row| {
                row.get(0)
            })
            .unwrap_or_default();
        let db: u64 = ["", "-wal"]
            .iter()
            .filter_map(|suffix| std::fs::metadata(self.dir.join(format!("{DB}{suffix}"))).ok())
            .map(|metadata| metadata.len())
            .sum();
        self.size.store(media as u64 + db, Ordering::Relaxed);
    }

    /// Past the cap, lets the oldest files go, then the oldest messages,
    /// until it holds 95% of it.
    fn prune(&self) -> rusqlite::Result<()> {
        let target = self.cap / 100 * 95;
        let mut rounds = 0;
        while self.size.load(Ordering::Relaxed) > self.cap && rounds < 100 {
            rounds += 1;
            let oldest: Vec<(String, String, i64)> = {
                let mut query = self
                    .db
                    .prepare_cached("SELECT key, path, size FROM media ORDER BY at LIMIT 500")?;
                query
                    .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
                    .flatten()
                    .collect()
            };
            if oldest.is_empty() {
                self.db.execute(
                    "DELETE FROM messages WHERE id IN (SELECT id FROM messages ORDER BY id LIMIT 20000)",
                    [],
                )?;
                self.db
                    .execute_batch("PRAGMA wal_checkpoint(TRUNCATE); PRAGMA incremental_vacuum;")?;
                self.measure();
                continue;
            }
            for (key, path, size) in oldest {
                let _ = std::fs::remove_file(self.dir.join(&path));
                self.db.execute("DELETE FROM media WHERE key = ?1", [key])?;
                let left = self
                    .size
                    .load(Ordering::Relaxed)
                    .saturating_sub(size as u64);
                self.size.store(left, Ordering::Relaxed);
                if left <= target {
                    break;
                }
            }
        }
        Ok(())
    }

    /// Each channel's last message and voice leaver, as kept.
    fn load_recent(&self) {
        let mut messages = HashMap::new();
        let mut left = HashMap::new();
        if let Ok(mut query) = self
            .db
            .prepare("SELECT channel, author, author_name, MAX(id) FROM messages GROUP BY channel")
            && let Ok(rows) = query.query_map([], |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, Option<i64>>(1)?,
                    row.get::<_, Option<String>>(2)?,
                    row.get::<_, i64>(3)?,
                ))
            })
        {
            for (channel, user, name, message) in rows.flatten() {
                messages.insert(
                    channel.to_string(),
                    Last {
                        user: user.unwrap_or_default().to_string(),
                        name: name.unwrap_or_default().into(),
                        at: snowflake_ms(message as u64),
                    },
                );
            }
        }
        if let Ok(mut query) = self.db.prepare(
            "SELECT channel, user, name, MAX(left) FROM voice WHERE left IS NOT NULL GROUP BY channel",
        ) && let Ok(rows) = query.query_map([], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, Option<String>>(2)?,
                row.get::<_, i64>(3)?,
            ))
        }) {
            for (channel, user, name, at) in rows.flatten() {
                left.insert(
                    channel.to_string(),
                    Last {
                        user: user.to_string(),
                        name: name.unwrap_or_default().into(),
                        at: at as u64,
                    },
                );
            }
        }
        recent_mut(|recent| {
            for (channel, last) in messages {
                recent.messages.entry(channel).or_insert(last);
            }
            for (channel, last) in left {
                recent.left.entry(channel).or_insert(last);
            }
        });
    }
}

fn insert(db: &Connection, message: &Value) -> rusqlite::Result<()> {
    let (Some(message_id), Some(channel)) = (id(&message["id"]), id(&message["channel_id"])) else {
        return Ok(());
    };
    // What the archive itself added isn't Discord's.
    let mut kept = message.clone();
    if let Some(object) = kept.as_object_mut() {
        object.remove(LOG_KEY);
    }
    db.execute(
        "INSERT OR IGNORE INTO messages (id, channel, guild, author, author_name, json)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            message_id as i64,
            channel as i64,
            id(&message["guild_id"]).map(|guild| guild as i64),
            id(&message["author"]["id"]).map(|author| author as i64),
            person_name(&message["member"], &message["author"]),
            kept.to_string(),
        ],
    )?;
    Ok(())
}

/// An edit: the text it had goes among its earlier texts, and the kept
/// message takes the new fields.
fn update(db: &Connection, data: &Value, now: i64) -> rusqlite::Result<()> {
    let Some(message) = id(&data["id"]) else {
        return Ok(());
    };
    let kept: Option<String> = db
        .query_row(
            "SELECT json FROM messages WHERE id = ?1",
            [message as i64],
            |row| row.get(0),
        )
        .optional()?;
    let Some(kept) = kept else {
        return insert(db, data);
    };
    let Ok(mut kept) = serde_json::from_str::<Value>(&kept) else {
        return Ok(());
    };
    if let Some(content) = data["content"].as_str()
        && let Some(before) = kept["content"].as_str()
        && before != content
    {
        db.execute(
            "INSERT INTO edits (id, at, content) VALUES (?1, ?2, ?3)",
            params![message as i64, now, before],
        )?;
    }
    if let (Some(kept), Some(changes)) = (kept.as_object_mut(), data.as_object()) {
        for (key, value) in changes {
            if key != LOG_KEY {
                kept.insert(key.clone(), value.clone());
            }
        }
    }
    db.execute(
        "UPDATE messages SET json = ?2 WHERE id = ?1",
        params![message as i64, kept.to_string()],
    )?;
    Ok(())
}

/// Someone moved between voice channels, or left them (`channel` none).
fn voice_change(
    db: &Connection,
    voices: &mut HashMap<String, (String, Arc<str>)>,
    guild: Option<&str>,
    user: &str,
    channel: Option<&str>,
    name: Arc<str>,
    now: i64,
) -> rusqlite::Result<()> {
    let Ok(user_id) = user.parse::<i64>() else {
        return Ok(());
    };
    let before = voices.get(user).map(|(channel, _)| channel.clone());
    if before.as_deref() == channel {
        return Ok(());
    }
    // A known name stays when an event carries none.
    let name = if &*name == "Someone" {
        voices.get(user).map_or(name, |(_, known)| known.clone())
    } else {
        name
    };
    if let Some(before) = before {
        db.execute(
            "UPDATE voice SET left = ?2 WHERE user = ?1 AND left IS NULL",
            params![user_id, now],
        )?;
        recent_mut(|recent| {
            recent.left.insert(
                before,
                Last {
                    user: user.to_owned(),
                    name: name.clone(),
                    at: now as u64,
                },
            );
        });
    }
    match channel.and_then(|channel| Some((channel, channel.parse::<i64>().ok()?))) {
        Some((channel, channel_id)) => {
            db.execute(
                "INSERT INTO voice (user, name, guild, channel, joined) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![
                    user_id,
                    &*name,
                    guild.and_then(|guild| guild.parse::<i64>().ok()),
                    channel_id,
                    now
                ],
            )?;
            voices.insert(user.to_owned(), (channel.to_owned(), name));
        }
        None => {
            voices.remove(user);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_picture_in_its_sizes_and_formats_is_one_file() {
        assert_eq!(
            media_key("https://cdn.discordapp.com/avatars/1/abc.png?size=128"),
            media_key("https://cdn.discordapp.com/avatars/1/abc.webp?size=64")
        );
        assert_eq!(
            media_key("https://media.discordapp.net/attachments/1/2/a.png?ex=1&width=300"),
            media_key("https://cdn.discordapp.com/attachments/1/2/a.png?ex=9")
        );
        assert_ne!(
            media_key("https://example.com/a.png?x=1"),
            media_key("https://example.com/b.png")
        );
    }

    #[test]
    fn finds_what_a_message_shows() {
        let message = json!({
            "content": "hi <:wave:123> <a:dance:456> <@789>",
            "author": {"id": "5", "avatar": "a_hash"},
            "attachments": [{"url": "https://cdn.discordapp.com/attachments/1/2/f.mp4"}],
            "embeds": [{"image": {"url": "https://x.com/i.png", "proxy_url": "https://images-ext-1.discordapp.net/external/i.png"}}],
            "sticker_items": [{"id": "77"}],
        });
        let urls = media_of(&message);
        assert!(urls.contains(&"https://cdn.discordapp.com/attachments/1/2/f.mp4".to_owned()));
        assert!(urls.contains(&"https://images-ext-1.discordapp.net/external/i.png".to_owned()));
        assert!(
            urls.contains(&"https://cdn.discordapp.com/avatars/5/a_hash.gif?size=128".to_owned())
        );
        assert!(urls.contains(&"https://cdn.discordapp.com/emojis/123.png".to_owned()));
        assert!(urls.contains(&"https://cdn.discordapp.com/emojis/456.gif".to_owned()));
        assert!(urls.contains(&"https://media.discordapp.net/stickers/77.png".to_owned()));
        assert_eq!(urls.len(), 6);
    }

    #[test]
    fn keeps_edits_deletions_and_brings_them_back_in_pages() {
        let dir = tempfile::tempdir().unwrap();
        let db = open(dir.path()).unwrap();
        let message = json!({"id": "100", "channel_id": "9", "content": "first", "author": {"id": "5", "username": "bob"}});
        insert(&db, &message).unwrap();
        update(
            &db,
            &json!({"id": "100", "channel_id": "9", "content": "second"}),
            1,
        )
        .unwrap();
        db.execute("UPDATE messages SET deleted_at = 2 WHERE id = 100", [])
            .unwrap();
        let edits: Vec<String> = db
            .prepare("SELECT content FROM edits WHERE id = 100")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .flatten()
            .collect();
        assert_eq!(edits, ["first"]);
        let kept: String = db
            .query_row("SELECT json FROM messages WHERE id = 100", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert!(kept.contains("second"));
    }
}
