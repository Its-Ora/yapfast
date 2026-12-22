//! Fork: a translator by AI. The header's button turns it on for the
//! channel shown, into French, then English, then off; the others'
//! messages then show translated, a batch at a time, kept so a message
//! is asked for once. Each batch goes to the first service with a key
//! that isn't resting: one that's rate limited, refuses its key or fails
//! rests a while and the next takes over. The keys are typed in
//! Settings' Translator page and kept in `translate.json` beside
//! `layout.json`, never logged.

use std::{
    collections::{HashMap, HashSet},
    hash::{Hash, Hasher},
    path::Path,
    sync::Arc,
    time::{Duration, Instant},
};

use iced::{
    Alignment, Element, Length, Task,
    widget::{column, row, text},
};
use serde::{Deserialize, Serialize};
use yapfast_core::chat::ChatMessage;

use crate::{
    app::{App, Message},
    controls::{Kind, action},
    pictures::Icon,
};

const FILE: &str = "translate.json";
/// At most this many messages, and about this much text, in one request.
const BATCH: usize = 20;
const BATCH_CHARS: usize = 6000;
/// After every service failed a batch, the next waits this long.
const STALL: Duration = Duration::from_secs(30);

/// A language messages are translated into.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Lang {
    French,
    English,
}

impl Lang {
    fn name(self) -> &'static str {
        match self {
            Lang::French => "French",
            Lang::English => "English",
        }
    }

    fn code(self) -> &'static str {
        match self {
            Lang::French => "FR",
            Lang::English => "EN",
        }
    }
}

/// A service the translator can ask: its OpenAI-like chat endpoint and
/// the model it uses unless Settings name another.
pub struct Service {
    pub id: &'static str,
    pub name: &'static str,
    pub url: &'static str,
    pub model: &'static str,
    /// Whether it takes `reasoning_effort`: its model then thinks little,
    /// as a translation needs, and answers sooner.
    pub effort: bool,
    /// Where its keys are made.
    pub keys_at: &'static str,
}

/// The services, in the order they're tried.
pub const SERVICES: [Service; 10] = [
    Service {
        id: "groq",
        name: "Groq",
        url: "https://api.groq.com/openai/v1/chat/completions",
        model: "openai/gpt-oss-120b",
        effort: true,
        keys_at: "console.groq.com/keys",
    },
    Service {
        id: "gemini",
        name: "Google Gemini",
        url: "https://generativelanguage.googleapis.com/v1beta/openai/chat/completions",
        model: "gemini-3.8-flash",
        effort: true,
        keys_at: "aistudio.google.com/apikey",
    },
    Service {
        id: "mistral",
        name: "Mistral",
        url: "https://api.mistral.ai/v1/chat/completions",
        model: "mistral-small-latest",
        effort: false,
        keys_at: "console.mistral.ai/api-keys",
    },
    Service {
        id: "openrouter",
        name: "OpenRouter",
        url: "https://openrouter.ai/api/v1/chat/completions",
        model: "openrouter/free",
        effort: false,
        keys_at: "openrouter.ai/keys",
    },
    Service {
        id: "cerebras",
        name: "Cerebras",
        url: "https://api.cerebras.ai/v1/chat/completions",
        model: "gpt-oss-120b",
        effort: true,
        keys_at: "cloud.cerebras.ai",
    },
    Service {
        id: "github",
        name: "GitHub Models",
        url: "https://models.github.ai/inference/chat/completions",
        model: "openai/gpt-4.1-mini",
        effort: false,
        keys_at: "github.com/settings/tokens (models: read)",
    },
    Service {
        id: "cohere",
        name: "Cohere",
        url: "https://api.cohere.ai/compatibility/v1/chat/completions",
        model: "command-a-03-2025",
        effort: false,
        keys_at: "dashboard.cohere.com/api-keys",
    },
    Service {
        id: "nvidia",
        name: "NVIDIA NIM",
        url: "https://integrate.api.nvidia.com/v1/chat/completions",
        model: "meta/llama-3.3-70b-instruct",
        effort: false,
        keys_at: "build.nvidia.com",
    },
    Service {
        id: "huggingface",
        name: "Hugging Face",
        url: "https://router.huggingface.co/v1/chat/completions",
        model: "meta-llama/Llama-3.3-70B-Instruct",
        effort: false,
        keys_at: "huggingface.co/settings/tokens",
    },
    Service {
        id: "sambanova",
        name: "SambaNova",
        url: "https://api.sambanova.ai/v1/chat/completions",
        model: "Meta-Llama-3.3-70B-Instruct",
        effort: false,
        keys_at: "cloud.sambanova.ai/apis",
    },
];

/// What `translate.json` keeps: each service's keys, and its model when
/// Settings name one.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Config {
    #[serde(default)]
    pub services: HashMap<String, Keys>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Keys {
    #[serde(default)]
    pub keys: Vec<String>,
    #[serde(default)]
    pub model: String,
}

impl Config {
    fn read(root: &Path) -> Self {
        std::fs::read(root.join(FILE))
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    fn write(&self, root: &Path) {
        let Ok(bytes) = serde_json::to_vec_pretty(self) else {
            return;
        };
        let path = root.join(FILE);
        let temporary = root.join("translate.json.new");
        if std::fs::create_dir_all(root).is_err()
            || std::fs::write(&temporary, bytes).is_err()
            || std::fs::rename(&temporary, &path).is_err()
        {
            tracing::warn!("could not keep the translator's settings");
        }
    }

    fn service(&mut self, index: usize) -> &mut Keys {
        self.services
            .entry(SERVICES[index].id.to_owned())
            .or_default()
    }

    pub fn keys(&self, index: usize) -> Option<&Keys> {
        self.services.get(SERVICES[index].id)
    }
}

/// A message's text as it was asked for: its item, its text's hash and
/// the language.
type Wanted = (String, u64, Lang);

/// What the translator holds while the window is open.
#[derive(Default)]
pub struct State {
    config: Option<Config>,
    /// The channels it's on for, and into what.
    rooms: HashMap<String, Lang>,
    done: HashMap<Wanted, Arc<str>>,
    asked: HashSet<Wanted>,
    busy: bool,
    stalled_until: Option<Instant>,
    /// Keys resting, by service and key, until when.
    resting: HashMap<(usize, usize), Instant>,
    /// What the last batch said: the service that answered, or why none
    /// did.
    pub status: Option<String>,
}

impl State {
    pub fn config(&mut self, root: &Path) -> &mut Config {
        self.config.get_or_insert_with(|| Config::read(root))
    }

    /// Into what `room` is translated, if it is.
    pub fn lang(&self, room: &str) -> Option<Lang> {
        self.rooms.get(room).copied()
    }

    /// `message`'s translation, when its channel is translated and it's
    /// been done.
    pub fn shown(&self, room: Option<&str>, message: &ChatMessage) -> Option<Arc<str>> {
        let lang = self.lang(room?)?;
        self.done
            .get(&(message.item.clone(), hash(&message.body), lang))
            .cloned()
    }
}

/// `message` with its translation for its text, when it's shown
/// translated.
pub fn translated(app: &App, message: &ChatMessage) -> Option<ChatMessage> {
    let text = app
        .fork
        .translate
        .shown(app.client.state().selected.as_deref(), message)?;
    let mut shown = message.clone();
    shown.body = text.to_string();
    Some(shown)
}

/// What's done with the translator.
#[derive(Clone, Debug)]
pub enum Event {
    /// The header's button: French, English, off.
    Toggle,
    /// Settings: a key typed, added, removed; a model typed.
    Key(usize, usize, String),
    AddKey(usize),
    RemoveKey(usize, usize),
    Model(usize, String),
    /// A batch came back.
    Done(Arc<Outcome>),
}

/// What became of a batch.
#[derive(Debug, Default)]
pub struct Outcome {
    wanted: Vec<Wanted>,
    texts: Option<Vec<String>>,
    /// The service that answered.
    by: Option<&'static str>,
    /// Keys to rest, and for how long.
    rest: Vec<((usize, usize), Duration)>,
    /// Why each service tried failed, in order.
    errors: Vec<String>,
}

pub fn update(app: &mut App, event: Event) -> Task<Message> {
    let root = app.client.root().to_owned();
    match event {
        Event::Toggle => {
            let Some(room) = app.client.state().selected.clone() else {
                return Task::none();
            };
            let translate = &mut app.fork.translate;
            match translate.rooms.get(&room) {
                None => {
                    translate.rooms.insert(room, Lang::French);
                }
                Some(Lang::French) => {
                    translate.rooms.insert(room, Lang::English);
                }
                Some(Lang::English) => {
                    translate.rooms.remove(&room);
                }
            }
            translate.stalled_until = None;
            relayout(app);
            return pump(app);
        }
        Event::Key(service, key, typed) => {
            let config = app.fork.translate.config(&root);
            if let Some(slot) = config.service(service).keys.get_mut(key) {
                typed.trim().clone_into(slot);
            }
            config.write(&root);
            forget_rests(app, service);
        }
        Event::AddKey(service) => {
            let config = app.fork.translate.config(&root);
            config.service(service).keys.push(String::new());
            config.write(&root);
        }
        Event::RemoveKey(service, key) => {
            let config = app.fork.translate.config(&root);
            let keys = &mut config.service(service).keys;
            if key < keys.len() {
                keys.remove(key);
            }
            config.write(&root);
            forget_rests(app, service);
        }
        Event::Model(service, typed) => {
            let config = app.fork.translate.config(&root);
            typed.trim().clone_into(&mut config.service(service).model);
            config.write(&root);
            forget_rests(app, service);
        }
        Event::Done(outcome) => {
            let translate = &mut app.fork.translate;
            translate.busy = false;
            let now = Instant::now();
            for (key, rest) in &outcome.rest {
                translate.resting.insert(*key, now + *rest);
            }
            for wanted in &outcome.wanted {
                translate.asked.remove(wanted);
            }
            match &outcome.texts {
                Some(texts) => {
                    for (wanted, translated) in outcome.wanted.iter().zip(texts) {
                        translate
                            .done
                            .insert(wanted.clone(), Arc::from(translated.as_str()));
                    }
                    translate.status = outcome.by.map(|by| format!("Last batch: {by}"));
                    relayout(app);
                }
                None => {
                    translate.stalled_until = Some(now + STALL);
                    translate.status = Some(if outcome.errors.is_empty() {
                        "No service answered".into()
                    } else {
                        outcome.errors.join("\n")
                    });
                }
            }
            return pump(app);
        }
    }
    Task::none()
}

/// A changed key or model is tried again at once.
fn forget_rests(app: &mut App, service: usize) {
    let translate = &mut app.fork.translate;
    translate.resting.retain(|(at, _), _| *at != service);
    translate.stalled_until = None;
}

/// Lays the timeline's text out again, as translations came or went.
fn relayout(app: &mut App) {
    app.measure(&crate::app::Messages::default(), true);
}

/// Sends the next batch of the shown channel's messages, when it's
/// translated and nothing is on its way.
pub fn pump(app: &mut App) -> Task<Message> {
    if app.fork.translate.config.is_none() {
        let root = app.client.root().to_owned();
        app.fork.translate.config(&root);
    }
    let Some(room) = app.client.state().selected.clone() else {
        return Task::none();
    };
    let translate = &app.fork.translate;
    let Some(lang) = translate.lang(&room) else {
        return Task::none();
    };
    let now = Instant::now();
    if translate.busy || translate.stalled_until.is_some_and(|until| until > now) {
        return Task::none();
    }
    // The newest first: they're the ones on screen.
    let mut batch: Vec<(Wanted, String)> = Vec::new();
    let mut chars = 0;
    for message in app.timeline.messages.iter().rev() {
        if message.own
            || message.notice.is_some()
            || message.deleted
            || message.blocked
            || message.ignored
            || message.body.trim().is_empty()
        {
            continue;
        }
        let wanted = (message.item.clone(), hash(&message.body), lang);
        if translate.done.contains_key(&wanted) || translate.asked.contains(&wanted) {
            continue;
        }
        if !batch.is_empty() && chars + message.body.len() > BATCH_CHARS {
            break;
        }
        chars += message.body.len();
        batch.push((wanted, message.body.clone()));
        if batch.len() == BATCH {
            break;
        }
    }
    if batch.is_empty() {
        return Task::none();
    }
    // Oldest first, as the conversation reads.
    batch.reverse();
    let root = app.client.root().to_owned();
    let translate = &mut app.fork.translate;
    translate.resting.retain(|_, until| *until > now);
    let resting = translate.resting.clone();
    let config = translate.config(&root).clone();
    let tries: Vec<Try> = SERVICES
        .iter()
        .enumerate()
        .flat_map(|(at, service)| {
            let keys = config.keys(at).cloned().unwrap_or_default();
            let model = if keys.model.is_empty() {
                service.model.to_owned()
            } else {
                keys.model
            };
            let resting = &resting;
            keys.keys
                .into_iter()
                .enumerate()
                .filter(move |(key, typed)| !typed.is_empty() && !resting.contains_key(&(at, *key)))
                .map(move |(key, typed)| Try {
                    at: (at, key),
                    name: service.name,
                    url: service.url,
                    effort: service.effort,
                    model: model.clone(),
                    key: typed,
                })
        })
        .collect();
    if tries.is_empty() {
        translate.status = Some(
            if config
                .services
                .values()
                .any(|keys| keys.keys.iter().any(|key| !key.is_empty()))
            {
                match translate.status.as_deref() {
                    Some(last)
                        if !last.starts_with("Every key") && !last.starts_with("Last batch") =>
                    {
                        format!("Every key is resting; trying again soon ({last})")
                    }
                    Some(last) if last.starts_with("Every key") => last.to_owned(),
                    _ => "Every key is resting; trying again soon".into(),
                }
            } else {
                "No key yet: add one in Settings, Translator".into()
            },
        );
        translate.stalled_until = Some(now + STALL);
        return Task::none();
    }
    translate.busy = true;
    for (wanted, _) in &batch {
        translate.asked.insert(wanted.clone());
    }
    let (wanted, texts): (Vec<_>, Vec<_>) = batch.into_iter().unzip();
    Task::perform(run(tries, lang, wanted, texts), |outcome| {
        Message::Fork(super::Event::Translate(Event::Done(Arc::new(outcome))))
    })
}

fn hash(text: &str) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    text.hash(&mut hasher);
    hasher.finish()
}

/// One key of one service to ask.
struct Try {
    at: (usize, usize),
    name: &'static str,
    url: &'static str,
    effort: bool,
    model: String,
    key: String,
}

/// Why a try failed, and how long its key rests.
struct Failed {
    rest: Duration,
    why: String,
}

/// Asks each try in turn until one translates the batch.
async fn run(tries: Vec<Try>, lang: Lang, wanted: Vec<Wanted>, texts: Vec<String>) -> Outcome {
    let mut outcome = Outcome {
        wanted,
        ..Outcome::default()
    };
    let client = match client() {
        Ok(client) => client,
        Err(error) => {
            outcome.errors.push(error);
            return outcome;
        }
    };
    let body = request_body(lang, &texts);
    for attempt in tries {
        match ask(&client, &attempt, &body, texts.len()).await {
            Ok(translated) => {
                outcome.texts = Some(translated);
                outcome.by = Some(attempt.name);
                return outcome;
            }
            Err(failed) => {
                // Only the gist: what the service said stays on screen.
                let gist = failed.why.split(':').next().unwrap_or_default();
                tracing::warn!(
                    service = attempt.name,
                    why = gist,
                    "translator: a service failed"
                );
                outcome.rest.push((attempt.at, failed.rest));
                outcome
                    .errors
                    .push(format!("{}: {}", attempt.name, failed.why));
            }
        }
    }
    outcome
}

fn client() -> Result<reqwest::Client, String> {
    static CLIENT: std::sync::OnceLock<Result<reqwest::Client, String>> =
        std::sync::OnceLock::new();
    CLIENT
        .get_or_init(|| {
            rustls::crypto::aws_lc_rs::default_provider()
                .install_default()
                .ok();
            reqwest::Client::builder()
                .user_agent(concat!("Yapfast/", env!("CARGO_PKG_VERSION")))
                .https_only(true)
                .connect_timeout(Duration::from_secs(10))
                .timeout(Duration::from_secs(150))
                .build()
                .map_err(|error| error.to_string())
        })
        .clone()
}

/// The request, but for its model: the instructions, and the messages as
/// a JSON array.
fn request_body(lang: Lang, texts: &[String]) -> serde_json::Value {
    let lang = lang.name();
    let instructions = format!(
        "You translate Discord chat messages into {lang}. The messages come from one \
         conversation, oldest first: use them as context for each other. Understand slang, \
         abbreviations, typos, gaming and internet jargon, and translate the meaning, never \
         word for word, keeping the tone (casual stays casual, short stays short). Keep \
         unchanged: Discord markup such as <@123>, <@&123>, <#123>, <:name:123>, \
         <a:name:123>, <t:123:R>, links, text in backticks, Markdown symbols, emoji and \
         names. A message already in {lang} comes back exactly as it was. Answer with only a \
         JSON array of strings, one translation per message, in the same order, as many as \
         you were given, and nothing else."
    );
    serde_json::json!({
        "temperature": 0.2,
        "messages": [
            { "role": "system", "content": instructions },
            { "role": "user", "content": serde_json::to_string(texts).unwrap_or_default() },
        ],
    })
}

async fn ask(
    client: &reqwest::Client,
    attempt: &Try,
    body: &serde_json::Value,
    count: usize,
) -> Result<Vec<String>, Failed> {
    let mut body = body.clone();
    body["model"] = attempt.model.clone().into();
    if attempt.effort {
        body["reasoning_effort"] = "low".into();
    }
    let failed = |rest: u64, why: String| Failed {
        rest: Duration::from_secs(rest),
        why,
    };
    let response = client
        .post(attempt.url)
        .bearer_auth(&attempt.key)
        .header("content-type", "application/json")
        .body(serde_json::to_vec(&body).unwrap_or_default())
        .send()
        .await
        .map_err(|error| failed(30, request_error(&error)))?;
    let status = response.status();
    if !status.is_success() {
        let retry_after = response
            .headers()
            .get("retry-after")
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.trim().parse::<u64>().ok());
        // What the service says went wrong, briefly.
        let said = response
            .bytes()
            .await
            .ok()
            .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
            .and_then(|answer| {
                let error = &answer["error"];
                error["message"]
                    .as_str()
                    .or_else(|| error.as_str())
                    .or_else(|| answer[0]["error"]["message"].as_str())
                    .map(|said| format!(": {}", said.chars().take(160).collect::<String>()))
            })
            .unwrap_or_default();
        return Err(match status.as_u16() {
            429 => failed(
                retry_after.unwrap_or(60).clamp(5, 3600),
                format!("rate limited{said}"),
            ),
            401 | 403 => failed(3600, format!("key refused ({status}){said}")),
            400 | 404 | 422 => failed(600, format!("refused the request ({status}){said}")),
            _ => failed(30, format!("answered {status}{said}")),
        });
    }
    let bytes = response
        .bytes()
        .await
        .map_err(|error| failed(30, request_error(&error)))?;
    let answer: serde_json::Value =
        serde_json::from_slice(&bytes).map_err(|_| failed(60, "answer isn't JSON".into()))?;
    let content = answer["choices"][0]["message"]["content"]
        .as_str()
        .ok_or_else(|| failed(60, "answer has no text".into()))?;
    parse(content, count).ok_or_else(|| failed(30, "answer isn't the translations".into()))
}

/// Why a request failed, in words, without the address it went to.
fn request_error(error: &reqwest::Error) -> String {
    if error.is_timeout() {
        return "too slow, timed out".into();
    }
    if error.is_connect() {
        return "couldn't connect".into();
    }
    let mut words = error.to_string();
    if let Some(at) = words.find(" for url") {
        words.truncate(at);
    }
    let mut source = std::error::Error::source(error);
    while let Some(cause) = source {
        words.push_str(": ");
        words.push_str(&cause.to_string());
        source = cause.source();
    }
    words.chars().take(200).collect()
}

/// The JSON array in a model's answer, past any reasoning or fences, if
/// it holds one translation per message.
fn parse(content: &str, count: usize) -> Option<Vec<String>> {
    let content = match content.rfind("</think>") {
        Some(end) => &content[end + "</think>".len()..],
        None => content,
    };
    let start = content.find('[')?;
    let end = content.rfind(']')?;
    let texts: Vec<String> = serde_json::from_str(content.get(start..=end)?).ok()?;
    (texts.len() == count).then_some(texts)
}

/// The header's button: lit, with the language, while the channel is
/// translated.
pub fn header_button<'a>(ctx: crate::ctx::Ctx<'a>) -> Option<Element<'a, Message>> {
    let room = ctx.state.selected.as_deref()?;
    let lang = ctx.fork.translate.lang(room);
    let theme = ctx.look.theme;
    let (face, label): (Element<'a, Message>, &'static str) = match lang {
        None => (
            ctx.look.glyph(Icon::Languages, 20, theme.nav_read).into(),
            "Translate to French",
        ),
        Some(lang) => (
            text(lang.code())
                .size(13)
                .font(crate::fonts::BOLD)
                .color(theme.channel_white)
                .into(),
            if lang == Lang::French {
                "Translating to French; next: English"
            } else {
                "Translating to English; next: off"
            },
        ),
    };
    Some(
        crate::widgets::Spot::new(
            ctx.look
                .face_button(
                    face,
                    crate::header::BUTTON,
                    label,
                    Some(Message::Fork(super::Event::Translate(Event::Toggle))),
                )
                .below(),
            ctx.header_spot,
        )
        .into(),
    )
}

/// Settings' Translator page: each service's keys and model.
pub fn settings_page<'a>(look: crate::look::Look<'a>, state: &'a State) -> Element<'a, Message> {
    static EMPTY: std::sync::OnceLock<Config> = std::sync::OnceLock::new();
    let config = state
        .config
        .as_ref()
        .unwrap_or_else(|| EMPTY.get_or_init(Config::default));
    let theme = look.theme;
    let send = |event: Event| Message::Fork(super::Event::Translate(event));
    let mut parts: Vec<Element<'a, Message>> = vec![crate::form::note(
        theme,
        "The header's translate button shows the others' messages in French, then English. \
         Services are tried in this order; a rate limited or failing key rests and the next \
         takes over. Keys stay on this computer, in translate.json.",
    )];
    if let Some(status) = &state.status {
        parts.push(crate::form::note(theme, status.as_str()));
    }
    for (at, service) in SERVICES.iter().enumerate() {
        let keys = config.keys(at);
        let mut rows: Vec<Element<'a, Message>> = Vec::new();
        rows.push(crate::form::padded(
            text(format!("Keys from {}", service.keys_at))
                .size(13)
                .color(theme.muted),
        ));
        for (index, key) in keys
            .map(|keys| keys.keys.as_slice())
            .unwrap_or_default()
            .iter()
            .enumerate()
        {
            let field = crate::controls::field(
                theme,
                iced::widget::Id::from(format!("translate-{}-{index}", service.id)),
                "Paste a key",
                key,
                true,
                true,
            )
            .on_input(move |typed| send(Event::Key(at, index, typed)))
            .width(Length::Fill);
            rows.push(crate::form::padded(
                row![
                    field,
                    action(
                        theme,
                        "Remove",
                        Kind::Ghost,
                        Some(send(Event::RemoveKey(at, index)))
                    )
                    .small()
                ]
                .spacing(8)
                .align_y(Alignment::Center),
            ));
        }
        let model = keys.map(|keys| keys.model.as_str()).unwrap_or_default();
        rows.push(crate::form::padded(
            row![
                text("Model").size(14).color(theme.text).width(60),
                crate::controls::field(
                    theme,
                    iced::widget::Id::from(format!("translate-{}-model", service.id)),
                    service.model,
                    model,
                    false,
                    true,
                )
                .on_input(move |typed| send(Event::Model(at, typed)))
                .width(Length::Fill),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
        ));
        rows.push(crate::form::padded(
            action(
                theme,
                "Add a key",
                Kind::Plain,
                Some(send(Event::AddKey(at))),
            )
            .small(),
        ));
        if let Some(section) = crate::form::section(service.name).extend(rows).view(look) {
            parts.push(section);
        }
    }
    column![crate::form::sections(parts)].into()
}

#[cfg(test)]
mod tests {
    use super::parse;

    #[test]
    fn reads_the_array_past_reasoning_and_fences() {
        let answer = "<think>[\"no\"]</think>\n```json\n[\"salut\", \"ça va ?\"]\n```";
        assert_eq!(
            parse(answer, 2),
            Some(vec!["salut".to_owned(), "ça va ?".to_owned()])
        );
        assert_eq!(parse(answer, 3), None);
        assert_eq!(parse("pas de tableau", 1), None);
    }
}
