use crate::fast::Fast;
use crate::key::Key;
use crate::prompts::{LIVE, read_text};
use crate::services::{Service, place};
use anyhow::{Result, bail};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use toml::{Table, Value};

macro_rules! section {
    ($name:ident { $($f:ident : $t:ty = $d:expr),* $(,)? }) => {
        #[derive(Clone, Debug, Deserialize)]
        #[serde(default, deny_unknown_fields)]
        pub struct $name { $(pub $f: $t),* }
        impl Default for $name { fn default() -> Self { Self { $($f: $d),* } } }
    };
}

/// A section whose lines may all be missing: what is not there is taken from somewhere else.
macro_rules! lines {
    ($name:ident { $($(#[$m:meta])* $f:ident : $t:ty),* $(,)? }) => {
        #[derive(Clone, Debug, Default, Deserialize)]
        #[serde(default, deny_unknown_fields)]
        pub struct $name { $($(#[$m])* pub $f: Option<$t>),* }
    };
}

/// How the pointer goes from one place to the next. Slow is for watching what it does; what it does and how long it looks at the screen is
/// the same. There used to be three of them, and their names are still understood.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Speed {
    #[serde(alias = "deliberate")]
    Slow,
    #[serde(alias = "balanced")]
    Fast,
    Turbo,
}

/// How long our own pointer takes for its way: ms for any way, more for each 1000 px, and at most.
pub type Way = [f64; 3];

/// What the program does differently where one question is asked after the other.
const ONE_BY_ONE: &str = include_str!("../defaults/one-by-one.toml");

/// How a service that remembers nothing is asked. OpenAI is always asked one question after the other; what is fast there is `tier`.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Pace {
    /// One question with a picture at a time: before the next one is asked, the one before is given up.
    Normal,
    /// Each goes out twice, and a new picture is asked about while the question about the old one is still open. The quickest answer counts.
    Fast,
}

/// Without a question at the side that makes up for having looked too early, it is better to wait a little longer after a step.
const FIRST_LOOK: Duration = Duration::from_millis(800);

/// The two values of `tier` that OpenAI's window offers.
pub const FAST: &str = "fast";
pub const STANDARD: &str = "default";

/// What the user reads: the interface, and what is written to them.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Language {
    /// That of Windows.
    Auto,
    Zh,
    En,
}

impl Language {
    pub fn name(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Zh => "zh",
            Self::En => "en",
        }
    }
}

/// The one that comes of it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Lang {
    #[default]
    Zh,
    En,
}

impl Lang {
    /// What Windows shows its own windows in. Whoever does not read Chinese gets English.
    fn of_windows() -> Self {
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn GetUserDefaultUILanguage() -> u16;
        }
        const CHINESE: u16 = 4;
        // tests must not depend on where they run
        if cfg!(test) || unsafe { GetUserDefaultUILanguage() } & 0x3FF == CHINESE { Self::Zh } else { Self::En }
    }

    pub fn name(self) -> &'static str {
        self.pick("zh", "en")
    }

    pub fn pick<T>(self, zh: T, en: T) -> T {
        if self == Self::Zh { zh } else { en }
    }
}

section!(App { local_apps: bool = false, language: Language = Language::Auto, proxy: String = String::new() });
section!(Memory { keep_days: u32 = 7 });
section!(Hotkeys { toggle: String = "ctrl+alt+shift+f9".into(), confirm: String = "ctrl+alt+shift+enter".into(), talk: String = "f8".into() });
section!(Audio { microphone: String = String::new() });
section!(Mouse { size: u32 = 20, rest_s: f64 = 4.0, speed: Speed = Speed::Fast, fast_ms: Way = [180.0, 260.0, 520.0], in_a_row_ms: Way = [110.0, 170.0, 320.0], slow_ms: Way = [380.0, 800.0, 1300.0], still_ms: u64 = 50, patience_ms: u64 = 2000, stroke_ms: u64 = 60 });
section!(Keyboard { letter_ms: u64 = 15, batch_chars: usize = 1 });
section!(Model { provider: String = OPENAI.into(), session: bool = true, quick: bool = true, lean: bool = false, film: bool = true, max_parallel: usize = 3, hedge_ms: u64 = 2500 });

// USD per 1M tokens of a model the program does not know; all 0: its own table counts.
section!(Price { input: f64 = 0.0, cached: f64 = 0.0, written: f64 = 0.0, output: f64 = 0.0 });

/// The built-in providers. A custom one names the one whose protocol it speaks.
pub const OPENAI: &str = "openai";
/// What listens all the time when OpenAI does it.
pub const GPT_LIVE: &str = "gpt-live-1.2";
pub const DEEPSEEK: &str = "deepseek";
/// One of the services of the user's own, see `services`. The one that works and the one that hears need not be the same.
pub const CUSTOM: &str = "custom";
/// What the one that hears is called in the list if it was written down by hand, see `Config::gather`.
pub const CUSTOM_EAR: &str = "custom_hear";
/// What the settings say instead of a name if nobody writes down what is said: then there is only typing.
const NOBODY: &str = "none";

/// Who writes down what the user says. That has nothing to do with who does the work.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Ear {
    OpenAi,
    DeepSeek,
    Custom,
}

impl Ear {
    pub fn named(name: &str) -> Option<Self> {
        [Self::OpenAi, Self::DeepSeek, Self::Custom].into_iter().find(|e| e.name().eq_ignore_ascii_case(name.trim()))
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::OpenAi => OPENAI,
            Self::DeepSeek => DEEPSEEK,
            Self::Custom => CUSTOM,
        }
    }

    fn all() -> String {
        [OPENAI, DEEPSEEK, CUSTOM].join("、")
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Api {
    /// Remembers the conversation as long as the connection lives.
    OpenAi,
    /// Remembers nothing: every question brings the whole conversation along.
    DeepSeek,
    /// A service of the user's own, of which nothing is known beforehand.
    Custom,
}

impl Api {
    pub fn named(name: &str) -> Option<Self> {
        [Self::OpenAi, Self::DeepSeek, Self::Custom].into_iter().find(|a| a.name().eq_ignore_ascii_case(name.trim()))
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::OpenAi => OPENAI,
            Self::DeepSeek => DEEPSEEK,
            Self::Custom => CUSTOM,
        }
    }
}

/// What pays for the requests to the model.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum AuthMode {
    ApiKey,
    /// The user's ChatGPT plan, through Sign in with ChatGPT.
    Chatgpt,
}

/// The only address a ChatGPT token may be sent to.
pub const OPENAI_URL: &str = "https://api.openai.com/v1";
const DEEPSEEK_URL: &str = "https://api.deepseek.com";

lines!(ProviderLines {
    api: String,
    /// Only in files of an earlier version. It means nothing any more.
    #[allow(dead_code)]
    preset: String,
    auth: AuthMode,
    model: String,
    effort: String,
    think: String,
    tier: String,
    speed: Pace,
    small_height: u32,
    halves: bool,
    show_press: bool,
    second_look: bool,
    second_look_times: usize,
    precise: bool,
    red_cross: bool,
    ahead: bool,
    twice: bool,
    plain_after_ms: u64,
    keep_tokens: u64,
    url: String,
    key_env: String,
    /// Only in files of an earlier version, where every provider had its own ear: see `HearLines`.
    live: String,
    transcribe: String,
    price: Price,
    /// Only of the one called "custom": which of the services of the user's own it is.
    service: String,
});

lines!(ServiceLines { name: String, url: String, key_env: String, model: String, speech_model: String });

lines!(HearLines {
    /// The name of an ear, or "none". Not there: that of the same maker as the model, or whoever there is a key for.
    by: String,
    /// The microphone is open all the time, not only while a key is held.
    always: bool,
});

/// The model that looks at the screen and works the mouse and the keyboard, and what goes with it.
#[derive(Clone, Debug)]
pub struct Provider {
    pub name: String,
    pub api: Api,
    pub auth: AuthMode,
    pub model: String,
    pub effort: String,
    pub think: String,
    /// Empty: there is nothing to choose.
    pub tier: String,
    pub pace: Pace,
    pub small_height: u32,
    /// Both halves of the screen go along with every picture, larger.
    pub halves: bool,
    /// After a click that changed nothing on the screen, the place goes along with the next picture, enlarged.
    pub show_press: bool,
    /// Before something small is pressed, the place is looked at once more, enlarged. Never with OpenAI, which is not asked what is small.
    pub second_look: bool,
    /// So many times at once that is asked. With more than one the first answer counts that agrees with the first look or with another one.
    pub second_look_times: usize,
    /// Every press of a mouse button waits for such a look at the place as it is at that moment, whatever the model says about it, and
    /// `second_look` is not needed. Never with OpenAI.
    pub precise: bool,
    /// On the picture for the model a small red cross marks the last press if that may have missed. Never with OpenAI.
    pub red_cross: bool,
    /// Think about the first step while somebody still has to say whether the words are enough to begin with, or were meant for us.
    pub ahead: bool,
    /// Every question about the screen is asked twice at the same time, and the quicker answer counts. Never with OpenAI.
    pub twice: bool,
    /// If nothing has come of a question after so long, because it thinks, it is asked again without thinking; 0: never. Only with DeepSeek:
    /// OpenAI would have to read the conversation anew.
    pub plain_after_ms: u64,
    pub keep_tokens: u64,
    pub url: String,
    /// The environment variable the key is in.
    pub key_env: String,
    /// The model that listens all the time. Empty: the microphone is only open while the user holds a key. The name of an ear: it is always
    /// open, but without such a model, see `hears_all`. This and the next one follow from `Config::ear`.
    pub live: String,
    /// Who writes down what is said, unless `live` is a model that listens by itself.
    pub transcribe: String,
    pub price: Price,
    /// The strict address has turned us down, and the usual one has not.
    pub loose: Arc<AtomicBool>,
    /// Whether the fast tier can be had with this key. A plan has its own.
    pub fast: Arc<Fast>,
}

/// Where a part of an API is, whether the address was written with a slash at its end or not.
pub fn at(url: &str, path: &str) -> String {
    format!("{}/{path}", url.trim_end_matches('/'))
}

impl Provider {
    /// As the program is delivered.
    fn of(api: Api) -> Self {
        let s = String::from;
        match api {
            Api::OpenAi => Self {
                name: s(OPENAI), api, auth: AuthMode::ApiKey, model: s("gpt-6.1-terra"), effort: s("none"), think: s("medium"), tier: s("fast"), pace: Pace::Normal, small_height: 600, halves: false, show_press: false, second_look: false, second_look_times: 1, precise: false, red_cross: false, ahead: false, twice: false, plain_after_ms: 0, keep_tokens: 32_000,
                url: s(OPENAI_URL), key_env: s("OPENAI_API_KEY"), live: String::new(), transcribe: s(OPENAI), price: Price::default(), loose: Arc::default(), fast: Arc::default(),
            },
            Api::DeepSeek => Self {
                name: s(DEEPSEEK), api, auth: AuthMode::ApiKey, model: s("deepseek-flash"), effort: s("none"), think: s("high"), tier: String::new(), pace: Pace::Fast, small_height: 0, halves: false, show_press: true, second_look: true, second_look_times: 1, precise: false, red_cross: true, ahead: true, twice: true, plain_after_ms: 4000, keep_tokens: 48_000,
                url: s(DEEPSEEK_URL), key_env: s("DEEPSEEK_API_KEY"), live: String::new(), transcribe: s(DEEPSEEK), price: Price::default(), loose: Arc::default(), fast: Arc::default(),
            },
            // where it is and what it is called has to be entered
            Api::Custom => Self {
                name: s(CUSTOM), api, auth: AuthMode::ApiKey, model: String::new(), effort: s("none"), think: s("medium"), tier: String::new(), pace: Pace::Normal, small_height: 0, halves: false, show_press: false, second_look: true, second_look_times: 1, precise: false, red_cross: true, ahead: false, twice: false, plain_after_ms: 0, keep_tokens: 24_000,
                url: String::new(), key_env: s("SAYHAND_CUSTOM_KEY"), live: String::new(), transcribe: s(OPENAI), price: Price::default(), loose: Arc::default(), fast: Arc::default(),
            },
        }
    }

    pub fn at(&self, path: &str) -> String {
        at(&self.url, path)
    }

    /// Every question is paid for with the whole conversation, and the user wants no more than one of them at a time.
    pub fn one_by_one(&self) -> bool {
        self.api != Api::OpenAi && self.pace == Pace::Normal
    }

    /// The address at which DeepSeek keeps to the functions as they are described; at the usual one it is free to write something else. There is
    /// nothing else at this address: no list of models and no speech.
    pub fn strict(&self) -> Option<String> {
        let official = self.api == Api::DeepSeek && self.url.trim_end_matches('/') == DEEPSEEK_URL;
        (official && !self.loose.load(Ordering::Relaxed)).then(|| at(DEEPSEEK_URL, "beta/responses"))
    }

    /// For the user: which provider, and what pays for it.
    pub fn label(&self) -> String {
        if self.auth == AuthMode::Chatgpt { format!("{} (ChatGPT plan)", self.name) } else { self.name.clone() }
    }

    /// It thinks before every answer, long enough that nothing is heard of it for a while.
    pub fn ponders(&self) -> bool {
        !matches!(self.effort.as_str(), "" | "none" | "minimal" | "low")
    }
}

impl Default for Provider {
    fn default() -> Self {
        Self::of(Api::OpenAi)
    }
}

section!(LiveLines { model: String = GPT_LIVE.into(), watch: bool = false, decide: String = "gpt-6-luna".into(), gate: f64 = 0.6, deepseek_gate: f64 = 0.5, act_gate: f64 = 0.3, open_apps: bool = false, open_gate: f64 = 0.8, ask_every_ms: u64 = 1000, pause_ms: u64 = 700, open_task: bool = true, task_talk_s: u64 = 120, task_quiet_s: u64 = 600, url: Option<String> = None, key_env: Option<String> = None });

/// How the model that listens is reached, and what it does.
#[derive(Clone, Debug, Default)]
pub struct Live {
    pub model: String,
    pub watch: bool,
    pub decide: String,
    pub url: String,
    pub key_env: String,
    /// The programs it is asked about after every piece of speech: which of them is to be opened now? Empty: it is not asked.
    pub apps: std::sync::Arc<Vec<String>>,
}

lines!(TranscribeLines { model: String, streaming_model: String, streaming_delay: String, url: String, key_env: String, languages: Vec<String>, keywords: Vec<String>, usd_per_hour: f64, streaming_usd_per_hour: f64, service: String });

/// Turns speech into text.
#[derive(Clone, Debug)]
pub struct Transcribe {
    pub api: Api,
    pub model: String,
    pub url: String,
    pub key_env: String,
    /// What is likely to be spoken; empty: it finds out by itself.
    pub languages: Vec<String>,
    /// Names it should know how to write.
    pub keywords: Vec<String>,
    pub usd_per_hour: f64,
    /// Writes down what is said while it is still being said. Empty: `model` does so at every pause.
    pub streaming_model: String,
    /// How long it waits for more before it is sure of a word.
    pub streaming_delay: String,
    pub streaming_usd_per_hour: f64,
}

section!(Budget { daily_usd: f64 = 0.0, total_usd: f64 = 0.0 });

impl Budget {
    /// The user's own runs only count. Runs with test material, which nobody may be watching, stop at 3 USD a day unless the config names a limit.
    pub fn for_tests(&self) -> Self {
        if self.daily_usd > 0.0 || self.total_usd > 0.0 { self.clone() } else { Self { daily_usd: 3.0, total_usd: 0.0 } }
    }
}
section!(Screen { adaptive: bool = false, stop_button: bool = true, fps: u32 = 30, jpeg_quality: u8 = 85, quiet_ms: u64 = 150, first_change_ms: u64 = 350, max_settle_ms: u64 = 1500 });
section!(Session { stall_guard: bool = false, ask_first: bool = true, away_s: u64 = 1800, stand_by_s: u64 = 60, task_clear_s: u64 = 45, go_on_s: f64 = 0.8, wait_screen_s: u64 = 600 });
section!(Log { dir: String = "logs".into(), text: bool = false, thoughts: bool = false, keep_days: u64 = 14, max_total_mb: u64 = 200, pictures: bool = false, pictures_mb: u64 = 200 });

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub app: App,
    #[serde(skip)]
    pub proxy: crate::proxy::Mode,
    pub memory: Memory,
    pub hotkeys: Hotkeys,
    pub audio: Audio,
    pub mouse: Mouse,
    pub keyboard: Keyboard,
    pub model: Model,
    /// Everything that is written down about providers, by their names.
    #[serde(rename = "provider")]
    providers: BTreeMap<String, ProviderLines>,
    #[serde(rename = "service")]
    services: BTreeMap<String, ServiceLines>,
    /// The one that is used.
    #[serde(skip)]
    pub provider: Provider,
    hear: HearLines,
    /// Who hears the user; None: nobody.
    #[serde(skip)]
    pub ear: Option<Ear>,
    pub live: LiveLines,
    transcribe: BTreeMap<String, TranscribeLines>,
    pub budget: Budget,
    pub screen: Screen,
    pub session: Session,
    pub log: Log,
    /// What is in the user's file and not as the program is delivered, for the log.
    #[serde(skip)]
    own: serde_json::Map<String, serde_json::Value>,
    /// The .env file that may hold keys.
    #[serde(skip)]
    pub env_file: std::path::PathBuf,
}

impl Config {
    /// Files and folders named in the settings, seen from the folder these are in.
    pub fn beside(mut self, dir: &Path) -> Self {
        self.log.dir = dir.join(&self.log.dir).to_string_lossy().into_owned();
        self.env_file = dir.join(".env");
        self
    }

    /// What a run goes by, for the log.
    pub fn for_the_log(&self) -> serde_json::Value {
        serde_json::json!({"plan": self.provider.auth == AuthMode::Chatgpt, "line": self.model.session, "at_a_time": self.model.max_parallel, "pictures": self.log.pictures, "own": self.own})
    }

    /// The language the user reads.
    pub fn lang(&self) -> Lang {
        match self.app.language {
            Language::Auto => Lang::of_windows(),
            Language::Zh => Lang::Zh,
            Language::En => Lang::En,
        }
    }

    /// The key in this variable. One that was entered for a service goes to where that was then, and nowhere else.
    pub fn key(&self, name: &str) -> Result<Key> {
        if let Some(s) = self.services().into_iter().find(|s| s.key_env == name)
            && let Some(only) = crate::key::Safe::usual().and_then(|safe| safe.only_for(name))
            && place(&s.url).as_ref() != Some(&only)
        {
            bail!("{} 的地址换了，需要重新填写 API Key", s.name);
        }
        Key::load(name, &self.env_file)
    }

    /// The services the user has brought along.
    pub fn services(&self) -> Vec<Service> {
        let there = self.services.iter().filter(|(_, l)| l.url.as_ref().is_some_and(|u| !u.trim().is_empty()));
        there
            .map(|(id, l)| {
                let s = |x: &Option<String>| x.as_deref().unwrap_or_default().trim().to_string();
                let key_env = Some(s(&l.key_env)).filter(|k| !k.is_empty()).unwrap_or(Service::key_name(id));
                Service { id: id.clone(), name: Some(s(&l.name)).filter(|n| !n.is_empty()).unwrap_or(id.clone()), url: s(&l.url), key_env, model: s(&l.model), speech_model: s(&l.speech_model) }
            })
            .collect()
    }

    /// Which of them is chosen for the work, and for speech. That says nothing about whether it is in use: somebody else may do it now.
    pub fn chosen_services(&self) -> [&str; 2] {
        let work = self.providers.iter().find(|(n, _)| n.trim().eq_ignore_ascii_case(CUSTOM)).and_then(|(_, l)| l.service.as_deref());
        let hear = self.transcribe.iter().find(|(n, _)| Ear::named(n) == Some(Ear::Custom)).and_then(|(_, l)| l.service.as_deref());
        [work, hear].map(|s| s.unwrap_or_default().trim())
    }

    /// An address may also stand beside the model, where there is no list. It becomes one of the list then.
    fn gather(&mut self) {
        let is = |s: &Option<String>| s.as_ref().is_some_and(|s| !s.trim().is_empty());
        let mut found = vec![];
        for (_, l) in self.providers.iter_mut().filter(|(n, l)| n.trim().eq_ignore_ascii_case(CUSTOM) && l.api.as_deref().is_none_or(|a| a == CUSTOM) && !is(&l.service) && is(&l.url)) {
            l.service = Some(CUSTOM.into());
            found.push((CUSTOM, ServiceLines { url: l.url.clone(), model: l.model.clone(), key_env: l.key_env.clone().or(Some("SAYHAND_CUSTOM_KEY".into())), ..ServiceLines::default() }));
        }
        for (_, l) in self.transcribe.iter_mut().filter(|(n, l)| Ear::named(n) == Some(Ear::Custom) && !is(&l.service) && is(&l.url)) {
            l.service = Some(CUSTOM_EAR.into());
            found.push((CUSTOM_EAR, ServiceLines { url: l.url.clone(), speech_model: l.model.clone(), key_env: l.key_env.clone().or(Some("SAYHAND_HEAR_KEY".into())), ..ServiceLines::default() }));
        }
        for (id, l) in found {
            self.services.entry(id.into()).or_insert(l);
        }
    }

    /// The service that is chosen under this heading. None: none is.
    fn service(&self, section: &str, id: Option<&str>) -> Result<Option<Service>, String> {
        let Some(id) = id.map(str::trim).filter(|s| !s.is_empty()) else { return Ok(None) };
        let all = self.services();
        let names = || all.iter().map(|s| s.id.as_str()).collect::<Vec<_>>().join("、");
        all.iter().find(|s| s.id == id).cloned().map(Some).ok_or_else(|| format!("[{section}] service = \"{id}\" 未定义，可用：{}", names()))
    }

    /// As the program is delivered.
    pub fn delivered() -> Self {
        Self::parse(include_str!("../defaults/settings.toml"), None).and_then(|c| c.settle(None)).expect("the settings that come with the program")
    }

    /// `provider`, `auth`: what the command line says, whatever is in the file.
    pub fn load(path: &Path, provider: Option<&str>, auth: Option<AuthMode>) -> Result<Self> {
        let text = read_text(path)?;
        let c = Self::parse(&text, provider).and_then(|c| c.settle(auth)).map(|c| Self { own: own_lines(&text), ..c });
        c.or_else(|e| bail!("{}\n{}", path.display(), e.trim_end()))
    }

    /// What the file leaves open is as the program is delivered, which is not in everything the same for every provider.
    fn parse(text: &str, provider: Option<&str>) -> Result<Self, String> {
        // on its own first: only then a mistake is reported with its line
        let mut c: Self = toml::from_str(text).map_err(|e| e.to_string())?;
        if let Some(p) = provider {
            c.model.provider = p.into();
        }
        // a provider that does not exist is reported later
        if !c.named(&c.model.provider).is_ok_and(|p| p.pace == Pace::Normal) {
            return Ok(c);
        }
        let (mut all, more): (Table, Table) = (toml::from_str(text).map_err(|e| e.to_string())?, toml::from_str(ONE_BY_ONE).map_err(|e| e.to_string())?);
        fill(&mut all, &more);
        let name = std::mem::take(&mut c.model.provider);
        c = all.try_into().map_err(|e: toml::de::Error| e.to_string())?;
        c.model.provider = name;
        Ok(c)
    }

    /// Find the provider that is wanted, and look whether it all can work.
    fn settle(mut self, auth: Option<AuthMode>) -> Result<Self, String> {
        self.proxy = crate::proxy::parse(&self.app.proxy)?;
        self.gather();
        self.provider = self.named(&self.model.provider)?;
        self.provider.auth = auth.unwrap_or(self.provider.auth);
        let p = &self.provider;
        let ear = match self.hear.by.as_deref().map(str::trim) {
            Some(by) if by.eq_ignore_ascii_case(NOBODY) => None,
            Some(by) => Some(Ear::named(by).ok_or_else(|| format!("[hear] by = \"{by}\" 不支持，可用：{}、{NOBODY}", Ear::all()))?),
            // as it was written down by an earlier version
            None if !p.live.is_empty() => Some(Ear::named(&p.live).unwrap_or(Ear::OpenAi)),
            None => Some(Ear::named(&p.transcribe).ok_or_else(|| format!("[provider.{}] transcribe = \"{}\" 不支持，可用：{}", p.name, p.transcribe, Ear::all()))?),
        };
        if self.hear.always == Some(false) {
            self.provider.live.clear();
        }
        let always = self.hear.always.unwrap_or(!self.provider.live.is_empty());
        self.heard_by(ear, always);
        self.check()?;
        Ok(self)
    }

    /// From now on this one hears the user. `always`: also while no key is held.
    pub fn heard_by(&mut self, ear: Option<Ear>, always: bool) {
        self.ear = ear;
        let p = &mut self.provider;
        p.live = match ear {
            Some(Ear::OpenAi) if always && (p.live.is_empty() || Ear::named(&p.live).is_some()) => self.live.model.clone(),
            Some(Ear::OpenAi) if always => std::mem::take(&mut p.live),
            Some(e) if always => e.name().into(),
            _ => String::new(),
        };
        p.transcribe = ear.map_or(NOBODY, Ear::name).into();
    }

    /// The settings name somebody who hears the user, or say that nobody does. Otherwise it is whoever can.
    pub fn ear_is_chosen(&self) -> bool {
        self.hear.by.is_some()
    }

    /// As it is chosen, even if there is nobody who could do it.
    pub fn always(&self) -> bool {
        self.hear.always.unwrap_or(!self.provider.live.is_empty())
    }

    /// The speed that is written down for one of these, or else the usual one, whether it can be used yet or not.
    pub fn pace_of(&self, name: &str, api: Api) -> Pace {
        self.providers.iter().find(|(n, _)| n.trim().eq_ignore_ascii_case(name)).and_then(|(_, l)| l.speed).unwrap_or(Provider::of(api).pace)
    }

    /// Whether every press is to be checked with it, in the same way.
    pub fn precise(&self, name: &str, api: Api) -> bool {
        self.providers.iter().find(|(n, _)| n.trim().eq_ignore_ascii_case(name)).and_then(|(_, l)| l.precise).unwrap_or(Provider::of(api).precise)
    }

    /// What is written down about this provider, completed by what the program is delivered with.
    pub fn named(&self, name: &str) -> Result<Provider, String> {
        let name = name.trim();
        let found = self.providers.iter().find(|(n, _)| n.trim().eq_ignore_ascii_case(name));
        let Some(api) = Api::named(found.and_then(|(_, l)| l.api.as_deref()).unwrap_or(name)) else {
            return Err(match found {
                None => {
                    let mut all: Vec<_> = [OPENAI, DEEPSEEK].map(String::from).into_iter().chain(self.providers.keys().cloned()).collect();
                    all.sort();
                    all.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
                    format!("[model] provider = \"{name}\" 未定义，可用：{}", all.join("、"))
                }
                Some((n, _)) => format!("[provider.{n}] api 应为 {OPENAI}、{DEEPSEEK} 或 {CUSTOM}"),
            });
        };
        let (base, mut l) = (Provider::of(api), found.map(|f| f.1.clone()).unwrap_or_default());
        if let Some(s) = self.service(&format!("provider.{name}"), l.service.as_deref().filter(|_| api == Api::Custom))? {
            (l.url, l.model, l.key_env) = (Some(s.url), Some(s.model), Some(s.key_env));
        }
        if api == Api::OpenAi && l.speed.is_some() {
            return Err(format!("[provider.{name}] speed 不用于 {OPENAI}，快慢用 tier = \"{FAST}\" 或 \"{STANDARD}\""));
        }
        let pace = l.speed.unwrap_or(base.pace);
        let fast = pace == Pace::Fast;
        // somebody may have called theirs "custom" before there was one here
        let own = Api::named(name).is_none_or(|a| a == Api::Custom);
        if own && (name.eq_ignore_ascii_case(LIVE) || name.is_empty() || name.contains(['\\', '/', ':', '*', '?', '"', '<', '>', '|', '.'])) {
            return Err(format!("[provider.{name}]：名称不能用作文件夹名（对应 prompts/<name>/）"));
        }
        Ok(Provider {
            name: if own { found.map_or(name, |f| f.0).trim().into() } else { api.name().into() },
            api,
            auth: l.auth.unwrap_or(base.auth),
            model: l.model.unwrap_or(base.model),
            effort: l.effort.unwrap_or(base.effort),
            think: l.think.unwrap_or(base.think),
            tier: l.tier.unwrap_or(base.tier),
            pace,
            small_height: l.small_height.unwrap_or(base.small_height),
            halves: l.halves.unwrap_or(base.halves),
            show_press: l.show_press.unwrap_or(base.show_press),
            second_look: l.second_look.unwrap_or(base.second_look) && api != Api::OpenAi,
            second_look_times: l.second_look_times.unwrap_or(base.second_look_times),
            precise: l.precise.unwrap_or(base.precise) && api != Api::OpenAi,
            red_cross: l.red_cross.unwrap_or(base.red_cross) && api != Api::OpenAi,
            ahead: l.ahead.unwrap_or(fast) && api == Api::DeepSeek,
            twice: l.twice.unwrap_or(fast) && api != Api::OpenAi,
            plain_after_ms: if api == Api::DeepSeek { l.plain_after_ms.unwrap_or(if fast { base.plain_after_ms } else { 0 }) } else { 0 },
            keep_tokens: l.keep_tokens.unwrap_or(base.keep_tokens),
            url: l.url.unwrap_or(base.url),
            key_env: l.key_env.unwrap_or(base.key_env),
            live: l.live.unwrap_or(base.live).trim().into(),
            transcribe: l.transcribe.unwrap_or(base.transcribe),
            price: l.price.unwrap_or(base.price),
            loose: base.loose,
            fast: base.fast,
        })
    }

    /// The model wipes its marks and goes on in the same answer: wiping is one of the steps of `act` then. GPT makes one function call an answer,
    /// whatever it is told: 300 of 312 times it did nothing but wipe, and was asked once more for the rest. DeepSeek is used to doing one after
    /// the other.
    pub fn wipes_along(&self) -> bool {
        self.provider.api == Api::OpenAi
    }

    /// What a step opens or loads is looked at early. DeepSeek waits in a way of its own.
    pub fn looks_early(&self) -> bool {
        self.provider.api == Api::OpenAi
    }

    /// So long it may take after a step that opens or loads something until the first change is to be seen. What comes later than that is noticed
    /// all the same, and asked about anew. None: as long as the model has been told.
    pub fn first_look(&self) -> Option<Duration> {
        let soon = Duration::from_millis(self.screen.first_change_ms);
        match self.provider.api {
            Api::OpenAi => None,
            _ if self.provider.one_by_one() => Some(soon.max(FIRST_LOOK)),
            _ => Some(soon),
        }
    }

    /// The microphone is always open, and what is said is written down by the transcription service at every pause.
    pub fn hears_all(&self) -> bool {
        Ear::named(&self.provider.live).is_some_and(|e| e != Ear::OpenAi)
    }

    /// Every sentence comes as a whole and is meant for us: with a key held, or typed.
    pub fn whole(&self) -> bool {
        self.provider.live.is_empty()
    }

    /// The always-on speech model, if there is to be one. It is OpenAI's, whoever the provider is.
    pub fn duplex(&self) -> Option<Live> {
        if self.hears_all() {
            return None;
        }
        let l = &self.live;
        let home = if self.provider.api == Api::OpenAi { self.provider.clone() } else { self.named(OPENAI).unwrap_or_default() };
        (!self.provider.live.is_empty()).then(|| Live {
            model: self.provider.live.clone(),
            watch: l.watch,
            decide: l.decide.clone(),
            url: l.url.clone().unwrap_or(home.url),
            key_env: l.key_env.clone().unwrap_or(home.key_env),
            apps: Default::default(),
        })
    }

    /// Who writes down what is said while the key is held; None: nobody does.
    pub fn transcriber(&self) -> Result<Option<Transcribe>, String> {
        self.ear.map(|e| self.transcriber_of(e)).transpose()
    }

    /// The address and the key are those of the provider from the same maker, unless others are written down.
    pub fn transcriber_of(&self, ear: Ear) -> Result<Transcribe, String> {
        let mut l = self.transcribe.iter().find(|(n, _)| Ear::named(n) == Some(ear)).map(|(_, l)| l.clone()).unwrap_or_default();
        if let Some(s) = self.service("transcribe.custom", l.service.as_deref().filter(|_| ear == Ear::Custom))? {
            (l.url, l.model, l.key_env) = (Some(s.url), Some(s.speech_model), Some(s.key_env));
        }
        let api = match ear {
            Ear::OpenAi => Api::OpenAi,
            Ear::DeepSeek => Api::DeepSeek,
            Ear::Custom => Api::Custom,
        };
        let home = match ear {
            Ear::Custom => Provider::of(api),
            _ if self.provider.api == api && self.provider.name != CUSTOM => self.provider.clone(),
            _ => self.named(api.name())?,
        };
        let (model, usd, streaming) = match ear {
            Ear::OpenAi => ("gpt-transcribe", 0.27, "gpt-live-transcribe"),
            Ear::DeepSeek => ("asr", 0.058, ""),
            Ear::Custom => ("", 0.0, ""),
        };
        Ok(Transcribe {
            api,
            model: l.model.unwrap_or(model.into()),
            url: l.url.unwrap_or(home.url),
            key_env: l.key_env.unwrap_or(home.key_env),
            languages: l.languages.unwrap_or_default(),
            keywords: l.keywords.unwrap_or_default(),
            usd_per_hour: l.usd_per_hour.unwrap_or(usd),
            streaming_model: l.streaming_model.unwrap_or(streaming.into()).trim().into(),
            streaming_delay: l.streaming_delay.unwrap_or("low".into()),
            streaming_usd_per_hour: l.streaming_usd_per_hour.unwrap_or(1.02),
        })
    }

    /// What can be read, but cannot work.
    fn check(&self) -> Result<(), String> {
        let (b, live, transcriber) = (&self.provider, self.duplex(), self.transcriber()?);
        let section = format!("[provider.{}]", b.name);
        if let Some(n) = self.transcribe.keys().find(|n| Ear::named(n).is_none()) {
            return Err(format!("[transcribe.{n}] 不支持，可用：{}", Ear::all()));
        }
        for (place, url) in [(section.as_str(), &b.url), ("[live]", live.as_ref().map_or(&b.url, |l| &l.url)), ("[transcribe]", transcriber.as_ref().map_or(&b.url, |t| &t.url))] {
            // speech may go over a line that stays open
            let line = place == "[transcribe]" && self.ear == Some(Ear::Custom) && url.starts_with("wss://");
            if !(line || url.starts_with("https://") || url.starts_with("http://")) {
                return Err(format!("{place} url 应以 https:// 或 http:// 开头，当前为 \"{url}\""));
            }
        }
        if b.model.trim().is_empty() {
            return Err(format!("{section} model 不能为空"));
        }
        if transcriber.as_ref().is_some_and(|t| t.model.trim().is_empty()) {
            return Err(format!("[transcribe.{}] model 不能为空", b.transcribe));
        }
        if b.auth == AuthMode::Chatgpt && (b.api != Api::OpenAi || b.url.trim_end_matches('/') != OPENAI_URL) {
            return Err(format!("{section} auth = \"chatgpt\" 只能用于 {OPENAI}，且 url 必须是 {OPENAI_URL}"));
        }
        let services = self.services();
        for (i, s) in services.iter().enumerate() {
            if !Service::may_be(&s.id) {
                return Err(format!("[service.{}] 的名称只能由英文字母、数字和下划线组成；显示的名称写在 name 里", s.id));
            }
            if let Some(o) = services[..i].iter().find(|o| o.key_env.eq_ignore_ascii_case(&s.key_env) && !o.is_at(&s.url)) {
                return Err(format!("[service.{}] 和 [service.{}] 地址不同，不能共用 {}", o.id, s.id, s.key_env));
            }
        }
        for (place, key) in [(section.as_str(), &b.key_env), ("[live]", live.as_ref().map_or(&b.key_env, |l| &l.key_env)), ("[transcribe]", transcriber.as_ref().map_or(&b.key_env, |t| &t.key_env))] {
            if key.is_empty() || !key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') || key.starts_with("sk") {
                return Err(format!("{place} key_env 应为环境变量名，例如 \"{}\"，不能是 key 本身", Provider::of(b.api).key_env));
            }
        }
        if b.api == Api::DeepSeek && !b.tier.is_empty() {
            return Err(format!("{section} tier 只用于 {OPENAI}"));
        }
        if b.api == Api::OpenAi && (b.halves || b.show_press) {
            return Err(format!("{section} halves 和 show_press 只用于 {DEEPSEEK}"));
        }
        if !(1..=5).contains(&b.second_look_times) {
            return Err(format!("{section} second_look_times 取值范围为 1–5，当前为 {}", b.second_look_times));
        }
        if !(12..=64).contains(&self.mouse.size) {
            return Err(format!("[mouse] size 取值范围为 12–64，当前为 {}", self.mouse.size));
        }
        if !(0.0..=3600.0).contains(&self.mouse.rest_s) {
            return Err(format!("[mouse] rest_s 取值范围为 0–3600，当前为 {}", self.mouse.rest_s));
        }
        for (name, way) in [("fast_ms", self.mouse.fast_ms), ("in_a_row_ms", self.mouse.in_a_row_ms), ("slow_ms", self.mouse.slow_ms)] {
            if way.iter().any(|v| !(0.0..=5000.0).contains(v)) || way[2] < way[0] {
                return Err(format!("[mouse] {name} 是三个毫秒数，取值范围为 0–5000，第三个不能小于第一个，当前为 {way:?}"));
            }
        }
        if !(1..=16).contains(&self.keyboard.batch_chars) {
            return Err("[keyboard] batch_chars 取值范围为 1–16".into());
        }
        if !(1..=200).contains(&self.keyboard.letter_ms) {
            return Err(format!("[keyboard] letter_ms 取值范围为 1–200，当前为 {}", self.keyboard.letter_ms));
        }
        if !(20..=120).contains(&self.mouse.stroke_ms) {
            return Err(format!("[mouse] stroke_ms 取值范围为 20–120，当前为 {}", self.mouse.stroke_ms));
        }
        if !(0.0..=3600.0).contains(&self.session.go_on_s) {
            return Err(format!("[session] go_on_s 取值范围为 0–3600，当前为 {}", self.session.go_on_s));
        }
        if self.session.stand_by_s > 3600 {
            return Err(format!("[session] stand_by_s 取值范围为 0–3600，当前为 {}", self.session.stand_by_s));
        }
        if !(1..=100).contains(&self.screen.jpeg_quality) {
            return Err(format!("[screen] jpeg_quality 取值范围为 1–100，当前为 {}", self.screen.jpeg_quality));
        }
        if !(1..=60).contains(&self.screen.fps) {
            return Err(format!("[screen] fps 取值范围为 1–60，当前为 {}", self.screen.fps));
        }
        if b.small_height != 0 && !(300..=1080).contains(&b.small_height) {
            return Err(format!("{section} small_height 应为 0 或 300–1080，当前为 {}", b.small_height));
        }
        for (name, v) in [("gate", self.live.gate), ("deepseek_gate", self.live.deepseek_gate), ("act_gate", self.live.act_gate)] {
            if !(0.0..=1.0).contains(&v) {
                return Err(format!("[live] {name} 取值范围为 0–1，当前为 {v}"));
            }
        }
        if self.live.ask_every_ms != 0 && !(500..=60_000).contains(&self.live.ask_every_ms) {
            return Err(format!("[live] ask_every_ms 应为 0 或 500–60000，当前为 {}", self.live.ask_every_ms));
        }
        if !(200..=10_000).contains(&self.live.pause_ms) {
            return Err(format!("[live] pause_ms 取值范围为 200–10000，当前为 {}", self.live.pause_ms));
        }
        if self.model.max_parallel == 0 {
            return Err("[model] max_parallel 至少为 1".into());
        }
        let k = &self.hotkeys;
        for (name, combo) in [("toggle", &k.toggle), ("confirm", &k.confirm)] {
            crate::keys::Combo::parse(combo).map_err(|_| format!("[hotkeys] {name} = \"{combo}\" 含有未知按键，格式如 \"ctrl+alt+shift+f9\""))?;
        }
        // no other program gets to see it, so what the executor types meanwhile does not become a shortcut
        if crate::keys::to_hold(&k.talk).is_none() {
            return Err(format!("[hotkeys] talk = \"{}\" 不可用：需为不产生输入的单个键，例如 \"f8\"、\"right_ctrl\"、\"mouse4\"", k.talk));
        }
        Ok(())
    }
}

/// Take from `more` what `own` does not say.
fn fill(own: &mut Table, more: &Table) {
    for (k, v) in more {
        match (own.get_mut(k), v) {
            (Some(Value::Table(o)), Value::Table(m)) => fill(o, m),
            (Some(_), _) => {}
            (None, _) => drop(own.insert(k.clone(), v.clone())),
        }
    }
}

/// One setting that stands on a line of its own.
struct Entry {
    line: usize,
    /// Section and key.
    path: Vec<String>,
    value: Value,
    /// It counts; otherwise there is a "# " before it.
    on: bool,
}

fn entries(text: &str) -> Vec<Entry> {
    // the names down to the first value, or to the end of a header
    fn down(mut t: Table) -> Option<(Vec<String>, Option<Value>)> {
        let mut path = vec![];
        loop {
            let (k, v) = t.into_iter().next()?;
            path.push(k);
            match v {
                Value::Table(inner) if inner.is_empty() => return Some((path, None)),
                Value::Table(inner) if inner.len() == 1 => t = inner,
                v => return Some((path, Some(v))),
            }
        }
    }
    let mut section = vec![];
    let mut all = vec![];
    for (line, l) in text.lines().enumerate() {
        let (l, on) = l.strip_prefix("# ").map_or((l, true), |l| (l, false));
        match toml::from_str(l).ok().and_then(down) {
            Some((path, None)) if on => section = path,
            Some((path, Some(value))) => all.push(Entry { line, path: [section.clone(), path].concat(), value, on }),
            _ => {}
        }
    }
    all
}

/// The lines in which this file differs from the delivered one, to be written into the log, which people send to others. Addresses, names of
/// keys and devices, folders and the words the user wants to be written right are nobody else's business: of a text only that there is one is
/// told, unless it stands in a line that everybody has.
fn own_lines(text: &str) -> serde_json::Map<String, serde_json::Value> {
    const THEIRS: [&str; 5] = ["url", "key_env", "microphone", "keywords", "dir"];
    let delivered = entries(include_str!("../defaults/settings.toml"));
    let mut out = serde_json::Map::new();
    for e in entries(text).into_iter().filter(|e| e.on) {
        // even its name tells where it is
        if e.path[0] == "service" {
            out.insert("service".into(), "changed".into());
            continue;
        }
        let usual = delivered.iter().find(|d| d.path == e.path);
        if usual.is_some_and(|d| d.on && d.value == e.value) {
            continue;
        }
        let harmless = matches!(e.value, Value::Boolean(_) | Value::Integer(_) | Value::Float(_)) || usual.is_some() && !e.path.last().is_some_and(|k| THEIRS.contains(&k.as_str()));
        out.insert(e.path.join("."), if harmless { serde_json::to_value(&e.value).unwrap_or_default() } else { "changed".into() });
    }
    out
}

/// The user's settings after an update. `old`, `new`: the file as it was delivered then and now. A line the user never changed is not a choice of
/// theirs, and becomes what it is now; all others stay. One that is gone would keep the program from starting, so it becomes a remark in any case.
pub fn renew(own: &str, old: &str, new: &str) -> String {
    let (before, now, lines) = (entries(old), entries(new), new.lines().collect::<Vec<_>>());
    let mut text: Vec<String> = own.lines().map(String::from).collect();
    for e in entries(own).into_iter().filter(|e| e.on) {
        let to = now.iter().find(|n| n.path == e.path);
        let untouched = before.iter().any(|b| b.on && b.path == e.path && b.value == e.value);
        let gone = to.is_none() && before.iter().any(|b| b.path == e.path);
        if (untouched || gone) && !to.is_some_and(|n| n.on && n.value == e.value) {
            text[e.line] = to.map_or_else(|| format!("# {}", text[e.line]), |n| lines[n.line].into());
        }
    }
    text.join("\n") + "\n"
}

/// An update never changes how the user is used to talk, whatever the program is delivered with from then on. `own`: their file before the
/// update. `old`: as it was delivered then. `new`: their file after it.
pub fn as_they_talk(own: &str, old: &str, new: String) -> Result<String, String> {
    let (theirs, before, now) = (entries(own), entries(old), entries(&new));
    let line = |all: &[Entry], path: &[&str]| all.iter().find(|e| e.on && e.path == path).map(|e| e.value.clone());
    let was = |path: &[&str]| line(&theirs, path).or_else(|| line(&before, path));
    let text = |v: Option<Value>| v.and_then(|v| Some(v.as_str()?.trim().to_string())).unwrap_or_default();
    let mut out = new.clone();
    let mut put = |section: &str, key: &str, value: Value| -> Result<(), String> {
        if line(&now, &[section, key]).as_ref() != Some(&value) {
            out = with_line(&out, section, key, &value.to_string())?;
        }
        Ok(())
    };
    if was(&["hear", "always"]).is_some() {
        put("hear", "always", was(&["hear", "always"]).expect("just seen"))?;
        return Ok(out);
    }
    // every provider had an ear of its own then; the one of who does the work counts
    let provider = Some(text(was(&["model", "provider"]))).filter(|p| !p.is_empty()).unwrap_or(OPENAI.into());
    let of = |key: &str| text(was(&["provider", &provider, key]));
    let (live, by) = (of("live"), of("transcribe"));
    let ear = if live.is_empty() { Ear::named(&by) } else { Some(Ear::named(&live).unwrap_or(Ear::OpenAi)) };
    put("hear", "always", Value::Boolean(!live.is_empty()))?;
    // that of the same maker is what comes of it anyway, and of a ChatGPT plan it depends on the keys there are
    if let Some(e) = ear.filter(|e| !e.name().eq_ignore_ascii_case(&provider)) {
        put("hear", "by", Value::from(e.name()))?;
    }
    if !live.is_empty() && Ear::named(&live).is_none() && live != GPT_LIVE {
        put("live", "model", Value::from(live))?;
    }
    Ok(out)
}

/// The settings without this section. Remarks stay: they may belong to what comes next.
pub fn without(own: &str, section: &str) -> Result<String, String> {
    let path: Vec<&str> = section.split('.').collect();
    let lines: Vec<usize> = entries(own).iter().filter(|e| e.on && e.path.len() == path.len() + 1 && e.path.iter().zip(&path).all(|(a, b)| a == b)).map(|e| e.line).collect();
    let mut text: Vec<&str> = vec![];
    for (i, l) in own.lines().enumerate() {
        if l.split('#').next().unwrap_or("").trim() == format!("[{section}]") {
            // the empty line before it was put there with it
            if text.last().is_some_and(|l| l.trim().is_empty()) {
                text.pop();
            }
        } else if !lines.contains(&i) {
            text.push(l);
        }
    }
    let text = text.join("\n") + "\n";
    let there = path.iter().try_fold(Value::Table(toml::from_str(&text).map_err(|e| e.to_string())?), |v, k| v.get(k).cloned());
    if there.is_some() { Err(format!("请在设置文件中删除 [{section}]")) } else { Ok(text) }
}

/// The settings with another value on one line, everything else as it was. `section`: such as "model" or "provider.openai". `value`: as it is
/// written in the file.
pub fn with_line(own: &str, section: &str, key: &str, value: &str) -> Result<String, String> {
    let path: Vec<&str> = section.split('.').chain([key]).collect();
    let mut text: Vec<String> = own.lines().map(String::from).collect();
    let new = format!("{key} = {value}");
    if let Some(e) = entries(own).iter().find(|e| e.on && e.path == path) {
        let old = &text[e.line];
        // the remark behind it stays, where it was if there is room
        let behind = old.match_indices(" #").map(|(i, _)| i).find(|i| toml::from_str::<Table>(&old[..*i]).is_ok());
        let remark = behind.map(|i| old[i + 1..].to_string());
        let at = behind.map_or(0, |i| old[..i + 1].chars().count());
        text[e.line] = remark.map_or(new.clone(), |r| format!("{new:<w$}{r}", w = at.max(new.len() + 1)));
    } else if let Some(i) = text.iter().position(|l| l.split('#').next().unwrap_or("").trim() == format!("[{section}]")) {
        text.insert(i + 1, new);
    } else {
        text.extend([String::new(), format!("[{section}]"), new]);
    }
    let text = text.join("\n") + "\n";
    // written in a way that this does not understand, such as model = { ... }
    let is = |t: &str| path.iter().try_fold(Value::Table(toml::from_str(t).ok()?), |v, k| v.get(k).cloned());
    let wanted = toml::from_str::<Table>(&format!("v = {value}")).ok().and_then(|t| t.get("v").cloned());
    if wanted.is_none() || is(&text) != wanted {
        return Err(format!("无法修改 [{section}] {key}，请在设置文件中手动修改"));
    }
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(text: &str) -> Result<Config, String> {
        Config::parse(text, None)?.settle(None)
    }

    /// What the file says is what counts without it: for each provider, for its listener and for whoever writes down speech.
    #[test]
    fn example_file_matches_defaults() {
        let text = include_str!("../defaults/settings.toml");
        for provider in [OPENAI, DEEPSEEK] {
            let file = Config::parse(text, Some(provider)).unwrap().settle(None).unwrap();
            let bare = read(&format!("[model]\nprovider = \"{provider}\"")).unwrap();
            let all = |c: &Config| format!("{:?} {:?} {:?} {:?} {:?} {:?} {:?} {:?} {:?} {:?} {:?} {:?}", (&c.app, &c.memory), (c.ear, c.always(), &c.live.model), c.provider, c.duplex(), (c.live.gate, c.live.deepseek_gate, c.live.act_gate, c.live.ask_every_ms, c.live.pause_ms, c.live.open_task, c.live.task_talk_s, c.live.task_quiet_s), c.model, c.hotkeys, c.mouse, c.screen, c.session, c.audio, (&c.budget, &c.log));
            assert_eq!(all(&file), all(&bare));
            let (mut a, b) = (file.transcriber().unwrap().unwrap(), bare.transcriber().unwrap().unwrap());
            if provider == OPENAI {
                assert_eq!(std::mem::take(&mut a.languages), ["zh", "en"], "a hint in the file");
            }
            assert_eq!(format!("{a:?}"), format!("{b:?}"));
        }
        assert_eq!(format!("{:?}", read("").unwrap().provider), format!("{:?}", Config::default().provider));
    }

    #[test]
    fn openai_is_asked_less_often_and_what_the_user_wrote_wins() {
        let values = |c: &Config| (c.model.quick, c.model.film, c.model.max_parallel, c.live.act_gate, c.live.ask_every_ms);
        let (often, seldom) = ((true, true, 3, 0.3, 1000), (false, true, 1, 0.6, 2000));
        let c = read("").unwrap();
        assert_eq!((values(&c), c.provider.tier.as_str(), c.live.pause_ms), (seldom, FAST, 700), "and nothing else");
        let c = read("[model]\nprovider = \"deepseek\"").unwrap();
        assert!(values(&c) == often && c.provider.twice && c.provider.effort == "none");
        // the others have two speeds, and the calm one asks as OpenAI is asked
        let of = |c: &Config| (c.provider.pace, c.provider.twice, c.provider.ahead, c.provider.plain_after_ms, c.first_look().map(|d| d.as_millis()));
        let (fast, normal) = ((Pace::Fast, true, true, 4000, Some(350)), (Pace::Normal, false, false, 0, Some(800)));
        assert_eq!(of(&c), fast);
        let calm = "[model]\nprovider = \"deepseek\"\n[provider.deepseek]\nspeed = \"normal\"";
        let c = read(calm).unwrap();
        assert_eq!((values(&c), of(&c)), (seldom, normal));
        assert!(c.provider.second_look && c.provider.show_press && c.provider.one_by_one(), "what makes it more exact stays");
        for (name, can) in [(OPENAI, false), (DEEPSEEK, true), (CUSTOM, true)] {
            let c = read(&format!("[provider.{name}]\nprecise = true")).unwrap();
            assert!(!Provider::of(Api::named(name).unwrap()).precise && c.named(name).unwrap().precise == can, "{name}");
        }
        let c = read(&format!("{calm}\ntwice = true\nplain_after_ms = 3000\n[live]\nask_every_ms = 1500")).unwrap();
        assert_eq!((c.provider.twice, c.provider.plain_after_ms, c.live.ask_every_ms, c.model.max_parallel), (true, 3000, 1500, 1), "what is written down wins");
        let c = read("[model]\nprovider = \"deepseek\"\n[provider.deepseek]\ntwice = false").unwrap();
        assert_eq!((values(&c), of(&c)), (often, (Pace::Fast, false, true, 4000, Some(350))), "as somebody has it who wanted to save");
        let own = |more: &str| read(&format!("[model]\nprovider = \"custom\"\n[provider.custom]\nurl = \"https://example.com/v1\"\nmodel = \"m\"\n{more}")).unwrap();
        // nobody knows what a service of the user's own takes for a question, or how many it answers at a time
        let c = own("");
        assert_eq!((values(&c), of(&c)), (seldom, normal));
        let c = own("speed = \"fast\"");
        assert_eq!((values(&c), of(&c)), (often, (Pace::Fast, true, false, 0, Some(350))), "there is nobody who could judge ahead of time");
        let c = read("").unwrap();
        assert!(c.first_look().is_none() && !c.provider.one_by_one() && !c.provider.twice);
        // also when it says what the others have
        let own = read("[model]\nmax_parallel = 3\n[live]\nact_gate = 0.45").unwrap();
        assert_eq!(values(&own), (false, true, 3, 0.45, 2000));
        // one that speaks the same protocol is asked in the same way, and the command line may name another
        let cheap = "[model]\nprovider = \"cheap\"\n[provider.cheap]\napi = \"openai\"\nmodel = \"m\"";
        let c = read(cheap).unwrap();
        assert_eq!((values(&c), c.provider.name.as_str()), (seldom, "cheap"));
        assert_eq!(Config::parse(cheap, Some("openai")).unwrap().settle(None).unwrap().provider.name, "openai");
        // the presets of an earlier version mean nothing any more: with either of them it is asked as it is now
        for old in ["fast", "normal"] {
            let c = read(&format!("[provider.openai]\npreset = \"{old}\"")).unwrap();
            assert_eq!((values(&c), c.provider.tier.as_str()), (seldom, FAST));
        }
    }

    /// What depends on the speed must not be on in the delivered file, or it would not; and the file says both values.
    #[test]
    fn the_delivered_file_leaves_open_what_depends_on_the_speed() {
        let text = include_str!("../defaults/settings.toml");
        let (all, lines) = (entries(text), text.lines().collect::<Vec<_>>());
        let made = |text: &str| format!("{:?}", read(&with_line(text, "model", "provider", "\"deepseek\"").unwrap()).unwrap());
        let mut n = 0;
        for e in entries(ONE_BY_ONE) {
            let there = all.iter().find(|a| a.path == e.path).unwrap_or_else(|| panic!("{:?} is not in the file", e.path));
            assert!(!there.on && there.value != e.value, "{:?}", e.path);
            assert!(lines[there.line].contains(&format!("openai: {}.", e.value)), "{}", lines[there.line]);
            // and without the "# " it is what the others have
            let on = text.replace(lines[there.line], &lines[there.line][2..]);
            assert_eq!(made(&on), made(text));
            n += 1;
        }
        assert!(n >= 4, "{n}");
        for (key, calm) in [("twice", "false"), ("ahead", "false"), ("plain_after_ms", "0")] {
            let there = all.iter().find(|a| a.path == ["provider", DEEPSEEK, key]).unwrap();
            assert!(!there.on && lines[there.line].contains(&format!("normal: {calm}.")), "{}", lines[there.line]);
            let works = |text: &str| format!("{:?}", read(&with_line(text, "model", "provider", "\"deepseek\"").unwrap()).unwrap().provider);
            assert_eq!(works(&text.replace(lines[there.line], &lines[there.line][2..])), works(text));
        }
        // whoever has the file of v0.2.0 and never touched these lines has both speeds to choose from
        let old = include_str!("../testdata/settings-v0.2.0.toml");
        let now = with_line(&renew(old, old, text), "model", "provider", "\"deepseek\"").unwrap();
        let calm = read(&with_line(&now, "provider.deepseek", "speed", "\"normal\"").unwrap()).unwrap();
        assert!(!calm.provider.twice && !calm.provider.ahead && calm.model.max_parallel == 1);
    }

    #[test]
    fn after_an_update_only_what_the_user_changed_is_kept() {
        let old = "[model]\nprovider = \"openai\"  # which\nquick = true  # old words\nmax_parallel = 3\ngone = 1\n\n[live]\nwatch = true\ngate = 0.6\n";
        let new = "[model]\nprovider = \"openai\"  # which one\npreset = \"fast\"\n# quick = true  # new words\n# max_parallel = 3\n\n[live]\nwatch = false\ngate = 0.6\n";
        assert_eq!(renew(old, old, new), "[model]\nprovider = \"openai\"  # which\n# quick = true  # new words\n# max_parallel = 3\n# gone = 1\n\n[live]\nwatch = false\ngate = 0.6\n");
        let own = "# mine\n[model]\nprovider = \"deepseek\"\nquick = false\nmax_parallel = 3\n[live]\nwatch = true\ngate = 0.8\n";
        assert_eq!(renew(own, old, new), "# mine\n[model]\nprovider = \"deepseek\"\nquick = false\n# max_parallel = 3\n[live]\nwatch = false\ngate = 0.8\n");
        assert_eq!(renew(own, new, new), own, "nothing was delivered that is different");
        assert_eq!(renew("[model]\ngone = 7\nmine = 1\n", old, new), "[model]\n# gone = 7\nmine = 1\n", "what is not known any more keeps nobody from starting");
    }

    #[test]
    fn an_update_does_not_change_how_the_user_talks() {
        let new = include_str!("../defaults/settings.toml").replace("\r\n", "\n");
        let after = |own: &str, old: &str| {
            let c = read(&as_they_talk(own, old, renew(own, old, &new)).unwrap()).unwrap();
            (c.provider.live.clone(), c.ear, c.always(), c.ear_is_chosen())
        };
        let c = read(&new).unwrap();
        assert!(c.provider.live.is_empty() && !c.always() && !c.ear_is_chosen(), "whoever is new holds a key");
        // every provider had an ear of its own, and the one of who does the work counts
        let old = "[model]\nprovider = \"openai\"\n[provider.openai]\nmodel = \"m\"\nlive = \"gpt-live-1.2\"\ntranscribe = \"openai\"\n[provider.deepseek]\nlive = \"\"\ntranscribe = \"deepseek\"\n";
        // never touched, or the line is not there any more
        assert_eq!(after(old, old), (GPT_LIVE.into(), Some(Ear::OpenAi), true, false));
        assert_eq!(after("[model]\nprovider = \"openai\"\n", old), (GPT_LIVE.into(), Some(Ear::OpenAi), true, false));
        // and what they chose
        let with = |changes: &[(&str, &str, &str)]| changes.iter().fold(old.to_string(), |t, (s, k, v)| with_line(&t, s, k, &format!("\"{v}\"")).unwrap());
        assert_eq!(after(&with(&[("provider.openai", "live", "")]), old), (String::new(), Some(Ear::OpenAi), false, false));
        assert_eq!(after(&with(&[("model", "provider", "deepseek"), ("provider.deepseek", "live", "deepseek")]), old), ("deepseek".into(), Some(Ear::DeepSeek), true, false));
        assert_eq!(after(&with(&[("model", "provider", "deepseek"), ("provider.deepseek", "live", "gpt-live-1.2")]), old), (GPT_LIVE.into(), Some(Ear::OpenAi), true, true));
        assert_eq!(after(&with(&[("provider.openai", "live", ""), ("provider.openai", "transcribe", "deepseek")]), old), (String::new(), Some(Ear::DeepSeek), false, true));
        assert_eq!(after(&with(&[("provider.openai", "live", "gpt-live-2")]), old).0, "gpt-live-2", "a model of their own");
        // from then on it is about the new lines
        assert_eq!(as_they_talk(&new, &new, new.clone()).unwrap(), new);
        let own = with_line(&with_line(&new, "hear", "always", "true").unwrap(), "hear", "by", "\"deepseek\"").unwrap();
        assert_eq!(after(&own, &new), ("deepseek".into(), Some(Ear::DeepSeek), true, true));
    }

    #[test]
    fn who_hears_has_nothing_to_do_with_who_works() {
        let how = |text: &str| read(text).map(|c| (c.ear, c.provider.live.clone(), c.transcriber().unwrap().map(|t| t.key_env)));
        let (plan, custom) = ("[provider.openai]\nauth = \"chatgpt\"\n", "[transcribe.custom]\nurl = \"https://a.example/v1\"\nmodel = \"ear\"\n");
        let key = |name: &str| Some(name.to_string());
        assert_eq!(how(&format!("{plan}[hear]\nby = \"deepseek\"")).unwrap(), (Some(Ear::DeepSeek), String::new(), key("DEEPSEEK_API_KEY")));
        assert_eq!(how(&format!("{plan}[hear]\nby = \"deepseek\"\nalways = true")).unwrap(), (Some(Ear::DeepSeek), "deepseek".into(), key("DEEPSEEK_API_KEY")));
        assert_eq!(how("[model]\nprovider = \"deepseek\"\n[hear]\nby = \"openai\"\nalways = true").unwrap(), (Some(Ear::OpenAi), GPT_LIVE.into(), key("OPENAI_API_KEY")));
        assert_eq!(how(&format!("{custom}[hear]\nby = \"custom\"\nalways = true")).unwrap(), (Some(Ear::Custom), "custom".into(), key("SAYHAND_HEAR_KEY")));
        assert_eq!(how("[hear]\nby = \"none\"\nalways = true").unwrap(), (None, String::new(), None), "there is only typing");
        // the new lines win over those of an earlier version
        assert_eq!(how("[provider.openai]\nlive = \"gpt-live-1.2\"\n[hear]\nalways = false").unwrap().1, "");
        assert!(how("[hear]\nby = \"me\"").unwrap_err().contains("openai、deepseek、custom、none"));
        assert!(how("[hear]\nby = \"custom\"").is_err(), "without an address");
        assert!(how(&custom.replace("https", "wss").replace("[t", "[hear]\nby = \"custom\"\n[t")).is_ok(), "a line that stays open");
    }

    #[test]
    fn a_service_of_the_users_own_is_an_address_and_a_name() {
        let c = read("[model]\nprovider = \"custom\"\n[provider.custom]\nurl = \"https://a.example/v1\"\nmodel = \"hand\"").unwrap();
        let p = &c.provider;
        assert_eq!((p.name.as_str(), p.api, p.model.as_str(), p.tier.as_str(), p.key_env.as_str()), (CUSTOM, Api::Custom, "hand", "", "SAYHAND_CUSTOM_KEY"));
        assert_eq!(c.transcriber().unwrap().unwrap().url, OPENAI_URL, "its address is not that of the ear");
        assert!(read("[model]\nprovider = \"custom\"").is_err());
        // one that somebody called so before there was one here works as it did
        let p = read("[model]\nprovider = \"custom\"\n[provider.custom]\napi = \"openai\"\nmodel = \"m\"").unwrap().provider;
        assert_eq!((p.name.as_str(), p.api, p.url.as_str(), p.key_env.as_str()), (CUSTOM, Api::OpenAi, OPENAI_URL, "OPENAI_API_KEY"));
        // while it is not used it may be there in half
        assert!(read("[provider.custom]\nurl = \"\"\nmodel = \"\"").is_ok());
    }

    #[test]
    fn one_line_is_changed_and_the_rest_stays() {
        let text = include_str!("../defaults/settings.toml").replace("\r\n", "\n");
        let other = with_line(&text, "provider.openai", "tier", "\"default\"").unwrap();
        assert_eq!((read(&text).unwrap().provider.tier.as_str(), read(&other).unwrap().provider.tier.as_str()), (FAST, STANDARD));
        let differs: Vec<_> = text.lines().zip(other.lines()).filter(|(a, b)| a != b).collect();
        assert_eq!((differs.len(), text.lines().count()), (1, other.lines().count()));
        assert_eq!(differs[0].0.find('#'), differs[0].1.find('#'), "the remark stays where it was");
        assert_eq!(with_line(&other, "provider.openai", "tier", "\"fast\"").unwrap(), text, "and back");
        assert_eq!(with_line("[live]\ngate = 0.5\n[model] # a\nquick = true\n", "model", "provider", "\"deepseek\"").unwrap(), "[live]\ngate = 0.5\n[model] # a\nprovider = \"deepseek\"\nquick = true\n");
        assert_eq!(with_line("", "model", "provider", "\"deepseek\"").unwrap().trim(), "[model]\nprovider = \"deepseek\"");
        assert!(with_line("model = { quick = true }\n", "model", "provider", "\"deepseek\"").is_err());
    }

    #[test]
    fn one_line_changes_the_provider_and_everything_that_goes_with_it() {
        let c = read("[model]\nprovider = \"deepseek\"").unwrap();
        assert_eq!((c.provider.name.as_str(), c.provider.model.as_str(), c.provider.at("responses").as_str()), ("deepseek", "deepseek-flash", "https://api.deepseek.com/responses"));
        let s = c.transcriber().unwrap().unwrap();
        assert!(c.duplex().is_none() && s.api == Api::DeepSeek);
        let keys = [&c.provider.key_env, &s.key_env, &c.provider.url, &s.url];
        assert!(keys.iter().all(|k| !k.to_lowercase().contains("openai")), "nothing of OpenAI is needed: {keys:?}");
        // and what was written down for it counts
        let c = read("[model]\nprovider = \"deepseek\"\n[provider.deepseek]\neffort = \"low\"\nurl = \"http://127.0.0.1:1/\"\n[provider.openai]\nmodel = \"other\"").unwrap();
        assert_eq!((c.provider.effort.as_str(), c.provider.model.as_str(), c.transcriber().unwrap().unwrap().url.as_str()), ("low", "deepseek-flash", "http://127.0.0.1:1/"));
        // the two can be mixed
        let c = read("[model]\nprovider = \"deepseek\"\n[provider.deepseek]\nlive = \"gpt-live-1.2\"\ntranscribe = \"openai\"").unwrap();
        let (l, s) = (c.duplex().unwrap(), c.transcriber().unwrap().unwrap());
        assert_eq!((l.key_env.as_str(), s.key_env.as_str(), s.api, c.provider.key_env.as_str()), ("OPENAI_API_KEY", "OPENAI_API_KEY", Api::OpenAi, "DEEPSEEK_API_KEY"));
        // one address for everything of a maker
        let c = read("[provider.openai]\nlive = \"gpt-live-1.2\"\nurl = \"https://proxy/v1\"").unwrap();
        assert_eq!((c.duplex().unwrap().url.as_str(), c.transcriber().unwrap().unwrap().url.as_str()), ("https://proxy/v1", "https://proxy/v1"));
        assert!(read("[provider.openai]\nlive = \"\"").unwrap().duplex().is_none());
    }

    #[test]
    fn one_language_for_everything_the_user_reads() {
        assert_eq!((read("").unwrap().app.language, read("").unwrap().lang()), (Language::Auto, Lang::Zh));
        for (name, lang) in [("zh", Lang::Zh), ("en", Lang::En)] {
            let c = read(&with_line(include_str!("../defaults/settings.toml"), "app", "language", &format!("\"{name}\"")).unwrap()).unwrap();
            assert_eq!((c.app.language.name(), c.lang(), c.lang().name()), (name, lang, name));
        }
        assert_eq!((Lang::Zh.pick("好", "ok"), Lang::En.pick("好", "ok")), ("好", "ok"));
        let e = read("[app]\nlanguage = \"fr\"").unwrap_err();
        assert!(e.contains("line 2") && e.contains("`zh`") && e.contains("`en`"), "{e}");
        assert_eq!((read("").unwrap().memory.keep_days, read("[memory]\nkeep_days = 0").unwrap().memory.keep_days), (7, 0));
    }

    #[test]
    fn proxy_follows_windows_by_default_and_can_be_overridden_or_disabled() {
        assert_eq!(read("").unwrap().proxy, crate::proxy::Mode::System);
        assert_eq!(read("[app]\nproxy = \"none\"").unwrap().proxy, crate::proxy::Mode::Direct);
        assert_eq!(
            read("[app]\nproxy = \"127.0.0.1:7890\"").unwrap().proxy,
            crate::proxy::Mode::Fixed(reqwest::Url::parse("http://127.0.0.1:7890").unwrap()),
        );
        assert!(read("[app]\nproxy = \"socks5://127.0.0.1:1080\"").is_err());
    }

    #[test]
    fn deepseek_listens_with_or_without_a_key_held() {
        let with = |live: &str| read(&format!("[model]\nprovider = \"deepseek\"\n[provider.deepseek]\nlive = \"{live}\""));
        let how = |c: Config| (c.whole(), c.hears_all(), c.duplex().map(|l| l.model));
        assert_eq!(how(read("[model]\nprovider = \"deepseek\"").unwrap()), (true, false, None), "as delivered");
        assert_eq!(how(with("").unwrap()), (true, false, None));
        for name in ["deepseek", " DeepSeek "] {
            assert_eq!(how(with(name).unwrap()), (false, true, None), "nothing of OpenAI is needed");
        }
        assert_eq!(how(with("gpt-live-1.2").unwrap()), (false, false, Some("gpt-live-1.2".into())));
        assert_eq!(how(read("[provider.openai]\nlive = \"deepseek\"").unwrap()), (false, true, None), "whoever does the work");
    }

    #[test]
    fn a_custom_provider() {
        let luna = "[model]\nprovider = \"cheap\"\n[provider.\"cheap\"]\napi = \"openai\"\nmodel = \"gpt-6-luna\"\n";
        let c = read(luna).unwrap();
        assert_eq!((c.provider.name.as_str(), c.provider.api, c.provider.model.as_str(), c.provider.small_height), ("cheap", Api::OpenAi, "gpt-6-luna", 600));
        assert!(read(&luna.replace("api = \"openai\"\n", "")).unwrap_err().contains("api 应为"));
        assert!(read("[model]\nprovider = \"Claude\"").unwrap_err().contains("deepseek、openai"));
        assert!(read(&luna.replace("cheap", "a/b")).unwrap_err().contains("prompts/"));
    }

    #[test]
    fn only_test_runs_have_a_limit_of_their_own() {
        let b = Budget::default();
        assert_eq!((b.daily_usd, b.total_usd), (0.0, 0.0));
        assert_eq!(b.for_tests().daily_usd, 3.0);
        assert_eq!(Budget { daily_usd: 0.0, total_usd: 10.0 }.for_tests().daily_usd, 0.0, "a named limit stays as it is");
    }

    #[test]
    fn the_names_of_the_three_speeds_are_still_understood() {
        let speed = |name: &str| Config::parse(&format!("[mouse]\nspeed = {name:?}"), None).unwrap().mouse.speed;
        assert_eq!(["fast", "balanced", "slow", "deliberate"].map(speed), [Speed::Fast, Speed::Fast, Speed::Slow, Speed::Slow]);
        assert_eq!(Config::default().mouse.speed, Speed::Fast);
        assert_eq!(speed("turbo"), Speed::Turbo);
        assert_eq!(read("").unwrap().keyboard.batch_chars, 1);
        for n in [0, 17] {
            assert!(read(&format!("[keyboard]\nbatch_chars = {n}")).is_err());
        }
        // whoever never touched it gets the new line with the next version
        let now = renew("[mouse]\nspeed = \"balanced\"\n", "[mouse]\nspeed = \"balanced\"\n", include_str!("../defaults/settings.toml"));
        assert!(now.contains("speed = \"fast\""), "{now}");
    }

    #[test]
    fn typos_are_rejected() {
        assert!(toml::from_str::<Config>("[mouse]\nspede = \"fast\"").is_err());
    }

    #[test]
    fn mistakes_name_the_file_and_the_line() {
        let path = std::env::temp_dir().join(format!("sayhand-settings-{}.toml", std::process::id()));
        let wrong = |text: &str| {
            std::fs::write(&path, text).unwrap();
            let e = format!("{:#}", Config::load(&path, None, None).unwrap_err());
            assert!(e.contains("sayhand-settings-"), "{e}");
            e
        };
        for (text, part) in [
            ("[mouse]\nspede = \"fast\"", "line 2"),
            ("[mouse]\nspeed = \"quick\"", "slow"),
            ("[modle]\nprovider = \"a\"", "modle"),
            ("[provider.openai]\nmodel = \"a\"\nmodel = \"b\"", "duplicate"),
            ("[provider.openai]\nmodel = \"\"", "model"),
            ("[provider.openai]\nauth = \"plan\"", "chatgpt"),
            ("[provider.openai]\nauth = \"chatgpt\"\nurl = \"https://proxy/v1\"", OPENAI_URL),
            ("[model]\nprovider = \"deepseek\"\n[provider.deepseek]\nauth = \"chatgpt\"", "auth"),
            ("[provider.openai]\nurl = \"api.openai.com\"", "https://"),
            ("[provider.openai]\nkey_env = \"sk-abc\"", "key_env"),
            ("[model]\nprovider = \"deepseek\"\n[provider.deepseek]\ntier = \"fast\"", "tier"),
            ("[provider.openai]\nspeed = \"fast\"", "tier"),
            ("[model]\nprovider = \"deepseek\"\n[provider.deepseek]\nspeed = \"slow\"", "normal"),
            ("[transcribe.other]\nmodel = \"a\"", "other"),
            ("[hear]\nby = \"gpt\"", "gpt"),
            ("[mouse]\nsize = 500", "12–64"),
            ("[mouse]\nstroke_ms = 5", "20–120"),
            ("[model]\nprovider = \"deepseek\"\n[provider.deepseek]\nsecond_look_times = 0", "1–5"),
            ("[session]\nstand_by_s = 4000", "0–3600"),
            ("[mouse]\nfast_ms = [180, 260]", "fast_ms"),
            ("[mouse]\nslow_ms = [380, 800, 100]", "slow_ms"),
            ("[keyboard]\nletter_ms = 0", "1–200"),
            ("[hotkeys]\ntoggle = \"ctrl+banana\"", "banana"),
        ] {
            assert!(wrong(text).contains(part), "{text}");
        }
        for key in ["a", "space", "enter", "ctrl", "esc", "ctrl+f8"] {
            assert!(wrong(&format!("[hotkeys]\ntalk = \"{key}\"")).contains("talk"), "{key}");
        }
        // whole numbers may be written where fractions are possible
        std::fs::write(&path, "\u{feff}[mouse]\r\nrest_s = 2\r\n[budget]\r\ndaily_usd = 0\r\n[hotkeys]\r\ntalk = \"pause\"").unwrap();
        assert_eq!(Config::load(&path, None, None).unwrap().mouse.rest_s, 2.0);
        assert_eq!(Config::load(&path, Some("DeepSeek"), None).unwrap().provider.name, "deepseek");
        assert_eq!(Config::load(&path, None, Some(AuthMode::Chatgpt)).unwrap().provider.auth, AuthMode::Chatgpt);
        assert!(Config::load(&path, Some("deepseek"), Some(AuthMode::Chatgpt)).is_err());
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn the_log_tells_the_settings_but_nothing_that_is_theirs_alone() {
        let path = std::env::temp_dir().join(format!("sayhand-settings-log-{}.toml", std::process::id()));
        let text = "[model]\nmax_parallel = 2\nsession = true\n[provider.openai]\nauth = \"chatgpt\"\nkey_env = \"MY_SECRET_NAME\"\n[audio]\nmicrophone = \"Zhang's phone\"\n[live]\nurl = \"https://relay.example/v1\"\n[log]\ndir = \"C:/Users/zhang/logs\"\n";
        std::fs::write(&path, text).unwrap();
        let v = Config::load(&path, None, None).unwrap().for_the_log();
        std::fs::remove_file(&path).unwrap();
        assert!(v["plan"] == true && v["at_a_time"] == 2 && v["pictures"] == false && v["own"]["model.max_parallel"] == 2, "{v}");
        assert!(v["own"]["audio.microphone"] == "changed" && v["own"]["provider.openai.key_env"] == "changed" && v["own"]["log.dir"] == "changed", "{v}");
        let all = v.to_string().to_lowercase();
        assert!(!["zhang", "secret", "relay", "http"].iter().any(|w| all.contains(w)), "{v}");
        // in a line nobody else has, a text may be anything
        let own = own_lines("[provider.openai]\nnote = \"Zhang\"\n");
        assert_eq!(own["provider.openai.note"], "changed");
        let own = own_lines("[service.secret_example]\nurl = \"https://secret.example\"\n[provider.custom]\nservice = \"secret_example\"\n");
        assert_eq!(serde_json::Value::from(own), serde_json::json!({"service": "changed", "provider.custom.service": "changed"}));
    }
}
