//! What the settings window shows and changes: whose hand works and whose ear listens, the accounts behind them, and how the user is heard.
//! Everything else is in the settings file. Keys are kept apart from it, see `key::Safe`, and so is what is known about the user, see `memory`.
use crate::config::{Api, AuthMode, CUSTOM, CUSTOM_EAR, Config, DEEPSEEK, Ear, FAST, Lang, OPENAI, Pace, Provider, STANDARD, Speed, with_line, without};
use crate::fast::{self, Why, is_fast};
use crate::key::{Key, Safe};
use crate::memory::{self, Memory};
use crate::prompts::{Home, read_text, write_text};
use crate::services::{self, Service};
use crate::trouble::Trouble;
use crate::ui::t;
use crate::{chatgpt, keys};
use anyhow::{Context, Result, anyhow};
use reqwest::StatusCode;
use serde_json::{Value, json};
use std::time::Duration;

/// The two things there are to choose.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Side {
    /// Who looks at the screen and works the mouse and the keyboard.
    Work,
    /// Who writes down what the user says.
    Hear,
}

impl Side {
    pub fn named(s: &str) -> Option<Self> {
        [Self::Work, Self::Hear].into_iter().find(|x| x.name() == s)
    }

    pub fn name(self) -> &'static str {
        if self == Self::Work { "work" } else { "hear" }
    }

    /// Where it stands in the settings which of the user's own services is chosen.
    fn section(self) -> &'static str {
        if self == Self::Work { "provider.custom" } else { "transcribe.custom" }
    }

    /// The model of this service that does it.
    fn model(self, s: &Service) -> &str {
        if self == Self::Work { &s.model } else { &s.speech_model }
    }

    /// Speech may also go over a line that stays open.
    fn takes(self, url: &str) -> bool {
        let ways: &[&str] = if self == Self::Hear { &["https://", "http://", "wss://"] } else { &["https://", "http://"] };
        ways.iter().any(|w| url.starts_with(w)) && !services::host(url).is_empty()
    }
}

/// The accounts, as the page of the window calls them.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Who {
    DeepSeek,
    /// A ChatGPT plan. It does not pay for speech.
    Plan,
    /// A key for OpenAI's API.
    Api,
    /// One of the services of the user's own, see `services`.
    Custom,
}

impl Who {
    pub fn named(s: &str) -> Option<Self> {
        [Self::DeepSeek, Self::Plan, Self::Api, Self::Custom].into_iter().find(|w| w.name() == s)
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::DeepSeek => "deepseek",
            Self::Plan => "plan",
            Self::Api => "api",
            Self::Custom => CUSTOM,
        }
    }

    /// The name of its provider in the settings.
    fn provider(self) -> &'static str {
        match self {
            Self::DeepSeek => DEEPSEEK,
            Self::Plan | Self::Api => OPENAI,
            Self::Custom => CUSTOM,
        }
    }

    fn ear(self) -> Option<Ear> {
        match self {
            Self::DeepSeek => Some(Ear::DeepSeek),
            Self::Plan => None,
            Self::Api => Some(Ear::OpenAi),
            Self::Custom => Some(Ear::Custom),
        }
    }

    fn of(ear: Ear) -> Self {
        match ear {
            Ear::OpenAi => Self::Api,
            Ear::DeepSeek => Self::DeepSeek,
            Ear::Custom => Self::Custom,
        }
    }
}

/// Which accounts there are.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Has {
    deepseek: bool,
    plan: bool,
    api: bool,
    /// A service of the user's own that works. Whether it wants a key is its own business.
    hand: bool,
    /// Who could hear: OpenAI, DeepSeek, and a service of the user's own.
    ears: [bool; 3],
}

impl Has {
    fn of(cfg: &Config) -> Self {
        Self::but(cfg, "")
    }

    /// Without this one of the user's own services.
    fn but(cfg: &Config, gone: &str) -> Self {
        let key = |api: &str| cfg.named(api).is_ok_and(|p| cfg.key(&p.key_env).is_ok());
        // it may have been given a key of its own
        let speech = |e: Ear| cfg.transcriber_of(e).is_ok_and(|x| cfg.key(&x.key_env).is_ok());
        Self { deepseek: key(DEEPSEEK), plan: chatgpt::signed_in(), api: key(OPENAI), hand: own(cfg, Side::Work, gone).is_some(), ears: [speech(Ear::OpenAi), speech(Ear::DeepSeek), own(cfg, Side::Hear, gone).is_some()] }
    }

    fn has(&self, side: Side, who: Who) -> bool {
        let ear = |e: Ear| self.ears[e as usize];
        match who {
            _ if side == Side::Hear => who.ear().is_some_and(ear),
            Who::DeepSeek => self.deepseek,
            Who::Plan => self.plan,
            Who::Api => self.api,
            Who::Custom => self.hand,
        }
    }

    /// Who can do it, now that somebody else is gone.
    fn next(&self, side: Side) -> Option<Who> {
        [Who::Plan, Who::Api, Who::DeepSeek, Who::Custom].into_iter().find(|w| self.has(side, *w))
    }
}

/// The service of the user's own that this side can rely on: the chosen one, otherwise the first that has a model for it. `gone`: not this one.
fn own(cfg: &Config, side: Side, gone: &str) -> Option<Service> {
    let mut all = cfg.services();
    all.retain(|s| s.id != gone && !side.model(s).is_empty() && side.takes(&s.url));
    let at = all.iter().position(|s| s.id == chosen_service(cfg, side)).unwrap_or(0);
    (at < all.len()).then(|| all.swap_remove(at))
}

fn chosen_service(cfg: &Config, side: Side) -> &str {
    cfg.chosen_services()[side as usize]
}

/// The account this provider needs. One the user has named needs its own key.
fn needs(p: &Provider) -> Who {
    match (p.api, p.auth) {
        _ if p.name == CUSTOM => Who::Custom,
        (Api::Custom, _) => Who::Custom,
        (Api::DeepSeek, _) => Who::DeepSeek,
        (Api::OpenAi, AuthMode::Chatgpt) => Who::Plan,
        (Api::OpenAi, AuthMode::ApiKey) => Who::Api,
    }
}

/// Who hears the user: whoever is chosen, if there is a key for them. If nobody is chosen, whoever can, before all the one of the same maker as
/// the model.
fn ear(cfg: &Config, has: Has) -> Option<Who> {
    let wanted = cfg.ear.map(Who::of);
    let others: &[Who] = if cfg.ear_is_chosen() { &[] } else { &[Who::DeepSeek, Who::Api] };
    wanted.into_iter().chain(others.iter().copied()).find(|w| has.has(Side::Hear, *w))
}

fn fit_to(cfg: &mut Config, has: Has) {
    // a model of somebody else, entered by hand, may have an ear with a key of its own
    if Api::named(&cfg.provider.name).is_none() {
        return;
    }
    let (e, always) = (ear(cfg, has), cfg.always());
    cfg.heard_by(e.and_then(Who::ear), always);
}

/// Without a key for speech the program still works, with whatever is typed.
pub fn fit(cfg: &mut Config) {
    let has = Has::of(cfg);
    fit_to(cfg, has);
}

/// Whoever hears the user now goes on doing so, whatever becomes of the model.
fn stays(cfg: &Config, has: Has) -> Lines {
    ear(cfg, has).map_or(vec![], |w| hear_with(Some(w)))
}

/// Lines of the settings file: section, key and value as it is written there.
type Lines = Vec<(String, &'static str, String)>;

fn text(s: &str) -> String {
    Value::from(s).to_string()
}

fn use_it(who: Who) -> Lines {
    let mut l = vec![("model".into(), "provider", text(who.provider()))];
    if let Who::Plan | Who::Api = who {
        l.push(("provider.openai".into(), "auth", text(if who == Who::Plan { "chatgpt" } else { "api_key" })));
    }
    l
}

/// None: nobody, there is only typing.
fn hear_with(who: Option<Who>) -> Lines {
    vec![("hear".into(), "by", text(who.and_then(Who::ear).map_or("none", Ear::name)))]
}

/// Everything that is written down about this service.
fn listed(s: &Service) -> Lines {
    let lines = [("name", &s.name), ("url", &s.url), ("key_env", &s.key_env), ("model", &s.model), ("speech_model", &s.speech_model)];
    // a new line goes to the top of its section
    lines.into_iter().rev().map(|(key, v)| (format!("service.{}", s.id), key, text(v))).collect()
}

/// `id`: which of the services of the user's own, if it is one.
fn put_on(side: Side, who: Option<Who>, id: &str) -> Lines {
    let mut l = if who == Some(Who::Custom) { vec![(side.section().into(), "service", text(id))] } else { vec![] };
    l.extend(match (side, who) {
        (Side::Work, Some(w)) => use_it(w),
        (Side::Work, None) => vec![],
        (Side::Hear, w) => hear_with(w),
    });
    l
}

/// Use this account from now on. `before`: which ones there were until now. If nobody has heard the user yet and this one can, it does that,
/// too: the same key is good for both.
fn begun(cfg: &Config, side: Side, who: Who, id: &str, before: Has) -> Lines {
    let mut l = put_on(side, Some(who), id);
    if side == Side::Work {
        l.extend(if ear(cfg, before).is_none() && matches!(who, Who::DeepSeek | Who::Api) { hear_with(Some(who)) } else { stays(cfg, before) });
    }
    l
}

/// Who takes over on one side, and which of the user's own services that is; None: nobody can.
type Next = Option<(Who, String)>;

/// None: this account is not the one in use there, and so nothing changes. `id`: which of the user's own services it is, if it is one. `before`,
/// `now`: which accounts there were and are.
fn heir(cfg: &Config, side: Side, who: Who, id: &str, before: Has, now: Has) -> Option<Next> {
    let there = if side == Side::Work { Some(needs(&cfg.provider)) } else { ear(cfg, before) };
    if there != Some(who) || who == Who::Custom && chosen_service(cfg, side) != id {
        return None;
    }
    Some(now.next(side).map(|w| (w, if w == Who::Custom { own(cfg, side, id).map(|s| s.id).unwrap_or_default() } else { String::new() })))
}

/// This account is gone. Nobody is left in place who has nothing to do it with. The arguments are those of `heir`.
fn ended(cfg: &Config, who: Who, id: &str, before: Has, now: Has) -> Lines {
    let mut l = vec![];
    for side in [Side::Work, Side::Hear].into_iter().filter(|s| who == Who::Custom && chosen_service(cfg, *s) == id) {
        l.push((side.section().into(), "service", text("")));
        // one that was written down by hand has its address there, too
        if [CUSTOM, CUSTOM_EAR].contains(&id) {
            l.push((side.section().into(), "url", text("")));
        }
    }
    if let Some(next) = heir(cfg, Side::Work, who, id, before, now) {
        // where one begins, if there is nobody
        let (w, id) = next.unwrap_or((if who == Who::Custom { Who::Api } else { who }, String::new()));
        l.extend(put_on(Side::Work, Some(w), &id));
    }
    l.extend(match heir(cfg, Side::Hear, who, id, before, now) {
        Some(next) => put_on(Side::Hear, next.as_ref().map(|n| n.0), next.as_ref().map_or("", |n| &n.1)),
        None => stays(cfg, now),
    });
    l
}

/// What was pressed, as lines of the settings. None: there is no such thing.
fn chosen(id: &str, value: &str, cfg: &Config) -> Option<Lines> {
    let line = |section: &str, key: &'static str, value: &str| vec![(section.to_string(), key, text(value))];
    Some(match (id, value) {
        ("work", _) => use_it(Who::named(value)?),
        ("hear", _) => hear_with(Some(Who::named(value).filter(|w| w.ear().is_some())?)),
        ("speed", "fast" | "normal") => line(&format!("provider.{}", gpt(cfg)), "tier", if value == "fast" { FAST } else { STANDARD }),
        // the others are asked in another way
        (SPEED_DEEPSEEK, "fast" | "normal") => line(&format!("provider.{}", used_as(cfg, Api::DeepSeek)), "speed", value),
        (SPEED_CUSTOM, "fast" | "normal") => line(&format!("provider.{}", used_as(cfg, Api::Custom)), "speed", value),
        (PRECISE_DEEPSEEK, "on" | "off") => vec![(format!("provider.{}", used_as(cfg, Api::DeepSeek)), "precise", (value == "on").to_string())],
        (PRECISE_CUSTOM, "on" | "off") => vec![(format!("provider.{}", used_as(cfg, Api::Custom)), "precise", (value == "on").to_string())],
        ("pointer", "fast" | "slow" | "turbo") => line("mouse", "speed", value),
        ("lang", "zh" | "en") => line("app", "language", value),
        ("mic", _) => line("audio", "microphone", value),
        ("mode", "key" | "open") => vec![("hear".into(), "always", (value == "open").to_string())],
        ("key", _) if keys::to_hold(value).is_some() => line("hotkeys", "talk", value),
        _ => return None,
    })
}

/// Why there is no fast tier for the GPT that is used now, as far as anybody knows. "account": the plan has none; "project": it is not allowed
/// where the key comes from; "now": OpenAI is just not giving it.
fn without_fast(cfg: &Config) -> Option<&'static str> {
    let p = cfg.named(gpt(cfg)).ok()?;
    let plan = p.auth == AuthMode::Chatgpt;
    Some(match fast::kept(plan, &p.url, &p.model)? {
        Why::Slower => "now",
        Why::Refused | Why::Missing if plan => "account",
        Why::Refused | Why::Missing => "project",
    })
}

/// Whatever was found out about the fast tier is not certain any more: it is another account, or the user wants it tried again.
fn try_fast_again(cfg: &Config) {
    if let Ok(p) = cfg.named(gpt(cfg)) {
        fast::forget_kept(&p.url, &p.model);
    }
}

/// Their switches for the speed; the one of GPT is only called "speed".
const SPEED_DEEPSEEK: &str = "speed-deepseek";
const SPEED_CUSTOM: &str = "speed-custom";
/// And those for a look at every place before it is pressed. GPT has none.
const PRECISE_DEEPSEEK: &str = "precise-deepseek";
const PRECISE_CUSTOM: &str = "precise-custom";

/// The provider that is meant by "GPT", "DeepSeek" or the user's own services: one the user has named counts while it is in use.
fn used_as(cfg: &Config, api: Api) -> &str {
    let p = &cfg.provider;
    if p.api == api && (api == Api::Custom || p.name != CUSTOM) { &p.name } else { api.name() }
}

fn gpt(cfg: &Config) -> &str {
    used_as(cfg, Api::OpenAi)
}

pub struct Accounts(pub Home);

impl Accounts {
    /// The settings as they are. If they cannot be read, the window still opens: it is where they can be reset.
    fn config(&self) -> Config {
        Config::load(&self.0.settings(), None, None).unwrap_or_else(|_| Config::delivered()).beside(&self.0.0)
    }

    /// The account in use is there.
    pub fn ready(&self) -> bool {
        let cfg = self.config();
        let named = Api::named(&cfg.provider.name).is_none();
        if named && cfg.provider.auth == AuthMode::ApiKey { cfg.key(&cfg.provider.key_env).is_ok() } else { Has::of(&cfg).has(Side::Work, needs(&cfg.provider)) }
    }

    pub fn apply_proxy(&self) {
        if let Ok(cfg) = Config::load(&self.0.settings(), None, None) {
            crate::proxy::set(cfg.proxy);
        }
    }

    pub fn lang(&self) -> Lang {
        self.config().lang()
    }

    /// As it stands in the settings.
    pub fn microphone(&self) -> String {
        self.config().audio.microphone
    }

    /// Whose model is at work.
    pub fn api(&self) -> Api {
        self.config().provider.api
    }

    /// The page on which the user can do something about it.
    pub fn page_about(&self, x: Trouble) -> &'static str {
        let p = self.config().provider;
        match x {
            // it is not a key that does the work, or not this one
            Trouble::Key(a) | Trouble::Region(a) if needs(&p) == Who::Plan || p.api != a => Side::Hear.name(),
            Trouble::Unfit if p.api != Api::Custom => Side::Hear.name(),
            Trouble::Silent | Trouble::NoMic => "speak",
            _ => Side::Work.name(),
        }
    }

    /// Everything the page shows. `mics`: the microphones there are.
    pub fn state(&self, mics: &[String]) -> Value {
        let cfg = self.config();
        let has = Has::of(&cfg);
        let gives = |id: &str, name: &str, value: &str, options: [[&str; 2]; 2]| json!({"id": id, "name": name, "value": value, "options": options});
        let mic = &cfg.audio.microphone;
        // the settings may name only a part of it
        let mic = mics.iter().find(|m| !mic.is_empty() && m.to_lowercase().contains(&mic.to_lowercase())).unwrap_or(mic);
        let tier = cfg.named(gpt(&cfg)).map(|p| p.tier).unwrap_or_default();
        // what was chosen stays in the settings; shown is the speed there really is, and why it is another one
        let why = without_fast(&cfg).filter(|_| is_fast(&tier));
        let mut speed = gives("speed", "speed", if is_fast(&tier) && why.is_none() { "fast" } else { "normal" }, [["normal", "normal"], ["fast", "quick"]]);
        speed["why"] = why.unwrap_or("").into();
        let other = |id: &str, api: Api| gives(id, "speed", if cfg.pace_of(used_as(&cfg, api), api) == Pace::Fast { "fast" } else { "normal" }, [["normal", "normal"], ["fast", "quick"]]);
        let precise = |id: &str, api: Api| gives(id, "precise", if cfg.precise(used_as(&cfg, api), api) { "on" } else { "off" }, [["off", "off"], ["on", "on"]]);
        let pointer = match cfg.mouse.speed { Speed::Fast => "fast", Speed::Slow => "slow", Speed::Turbo => "turbo" };
        let rows = [
            speed,
            json!({"id":"pointer", "name":"pointer", "value":pointer, "options":[["slow","slow"], ["fast","fast"], ["turbo","turbo"]]}),
            other(SPEED_DEEPSEEK, Api::DeepSeek),
            other(SPEED_CUSTOM, Api::Custom),
            precise(PRECISE_DEEPSEEK, Api::DeepSeek),
            precise(PRECISE_CUSTOM, Api::Custom),
        ];
        let key = |name: &str| cfg.named(name).ok().and_then(|p| cfg.key(&p.key_env).ok()).map(|k| json!({"tail": k.tail()}));
        let service = |s: &Service| {
            let key = cfg.key(&s.key_env).ok();
            json!({"id": s.id, "name": s.name, "url": s.url, "host": s.host(), "key": key.is_some(), "tail": key.map_or(String::new(), |k| k.tail().into()), "work": s.model, "hear": s.speech_model})
        };
        let hand = needs(&cfg.provider);
        let hears = ear(&cfg, has);
        let own = |side: Side, on: bool| own(&cfg, side, "").filter(|_| on).map_or(String::new(), |s| s.id);
        json!({
            "work": if has.has(Side::Work, hand) { hand.name() } else { "" },
            "hear": hears.map_or("", Who::name),
            "services": cfg.services().iter().map(service).collect::<Vec<_>>(),
            "service": {"work": own(Side::Work, hand == Who::Custom), "hear": own(Side::Hear, hears == Some(Who::Custom))},
            "acc": {"plan": chatgpt::mail().map(|m| json!({"mail": m})), "api": key(OPENAI), "deepseek": key(DEEPSEEK)},
            "lang": cfg.lang().name(),
            "rows": rows,
            "talk": {"mode": if cfg.always() { "open" } else { "key" }, "key": cfg.hotkeys.talk, "name": keys::pretty(&cfg.hotkeys.talk), "mic": mic, "mics": mics},
            "prefs": {"lines": memory::items(&self.preferences()), "most": memory::MOST, "log": Self::memory().is_ok_and(|m| m.any())},
        })
    }

    /// What is known about the user. How long records are kept makes no difference here.
    fn memory() -> Result<Memory> {
        Memory::usual(0).context(NO_HOME)
    }

    /// The user's own preferences, as they stand in the file.
    pub fn preferences(&self) -> String {
        Self::memory().map(|m| m.preferences()).unwrap_or_default()
    }

    /// Whoever is at work reads them again before the next step. `was`: what the user has seen of them; None: all of them are to be `now`.
    pub fn set_preferences(&self, was: Option<&[String]>, now: &[String]) -> Result<()> {
        let m = Self::memory()?;
        let all = was.map(|was| memory::merged(was, now, &memory::items(&m.preferences())));
        m.set_preferences(&memory::written(all.as_deref().unwrap_or(now)))
    }

    /// Delete what was done on the days before and today; whoever is at work forgets it, too.
    pub fn clear_history(&self) -> Result<()> {
        Self::memory()?.clear()
    }

    fn write(&self, lines: Lines) -> Result<()> {
        self.write_but(lines, None)
    }

    /// `gone`: a section that is not to be there any more.
    fn write_but(&self, lines: Lines, gone: Option<&str>) -> Result<()> {
        let path = self.0.settings();
        let mut all = read_text(&path)?;
        for (section, key, value) in lines {
            all = with_line(&all, &section, key, &value).map_err(anyhow::Error::msg)?;
        }
        if let Some(section) = gone {
            all = without(&all, section).map_err(anyhow::Error::msg)?;
        }
        write_text(&path, &all)
    }

    pub fn set(&self, id: &str, value: &str) -> Result<()> {
        let cfg = self.config();
        let mut l = chosen(id, value, &cfg).with_context(|| format!("{id} = {value}"))?;
        if id == "speed" {
            try_fast_again(&cfg);
        }
        if id == Side::Work.name() {
            l.extend(stays(&cfg, Has::of(&cfg)));
        }
        self.write(l)
    }

    /// Everything as it was delivered, but whoever is connected stays, and so do who is used and the language.
    pub fn reset(&self) -> Result<()> {
        let cfg = self.config();
        self.0.restore()?;
        let mut l: Lines = cfg.services().iter().flat_map(listed).collect();
        l.extend([Side::Work, Side::Hear].into_iter().filter(|s| !chosen_service(&cfg, *s).is_empty()).map(|s| (s.section().into(), "service", text(chosen_service(&cfg, s)))));
        l.extend(use_it(needs(&cfg.provider)));
        l.extend(stays(&cfg, Has::of(&cfg)));
        l.push(("app".into(), "language", text(cfg.app.language.name())));
        self.write(l)
    }

    /// Try the key, keep it, and use it on this side. The error is for the page.
    pub async fn connect(&self, side: Side, who: Who, key: &str) -> Result<(), String> {
        let p = self.config().named(who.provider())?;
        let sane = Key::from(&p.key_env, key).map_err(|_| t(BAD_KEY.0, BAD_KEY.1))?;
        try_key(&p, &sane).await?;
        let keep = || -> Result<()> {
            let before = Has::of(&self.config());
            Safe::usual().context(NO_HOME)?.put(&p.key_env, key)?;
            try_fast_again(&self.config());
            self.write(begun(&self.config(), side, who, "", before))
        };
        keep().map_err(|e| format!("{e:#}"))
    }

    /// The user has signed in with ChatGPT.
    pub fn signed_in(&self) -> Result<()> {
        let cfg = self.config();
        try_fast_again(&cfg);
        self.write(begun(&cfg, Side::Work, Who::Plan, "", Has::of(&cfg)))
    }

    /// The key that goes to this address: the one just entered, otherwise the one that this service has already, if it belongs there. None:
    /// there is none, and some services want none. `id`: empty for a new one.
    pub fn key_for(&self, id: &str, url: &str, key: &str) -> Result<Option<Key>, String> {
        if !key.trim().is_empty() {
            return Key::from(CUSTOM, key).map(Some).map_err(|_| t(BAD_KEY.0, BAD_KEY.1).into());
        }
        let cfg = self.config();
        Ok(cfg.services().iter().find(|s| s.id == id && s.is_at(url)).and_then(|s| cfg.key(&s.key_env).ok()))
    }

    /// Keep a service that has been tried just now, and use it on this side. `id`: empty for a new one. Returns the id. A key that is not
    /// entered is the one from before, unless the address leads somewhere else now.
    pub fn enter(&self, side: Side, id: &str, name: &str, url: &str, key: &str, model: &str) -> Result<String> {
        let cfg = self.config();
        let all = cfg.services();
        let old = all.iter().find(|s| s.id == id);
        anyhow::ensure!(id.is_empty() || old.is_some(), "{}", t("这个服务商已经删除", "This service is gone"));
        let mut new = old.cloned().unwrap_or_else(|| Service { id: Service::id_for(url, |id| all.iter().any(|s| s.id.eq_ignore_ascii_case(id))), ..Service::default() });
        (new.url, new.name) = (url.trim().into(), name.trim().into());
        if new.name.is_empty() {
            new.name = new.host();
        }
        *(if side == Side::Work { &mut new.model } else { &mut new.speech_model }) = model.trim().into();
        // whatever else is written there, the program could not start with it
        anyhow::ensure!(side.takes(&new.url) && !side.model(&new).is_empty(), "{}", t("地址或模型名称无效", "Invalid address or model name"));
        let other = if side == Side::Work { Side::Hear } else { Side::Work };
        anyhow::ensure!(other.model(&new).is_empty() || other.takes(&new.url), "{}", t("这个地址只能用来听写。请另外添加一个，原来的留给操作模型", "This address is only good for speech. Add it as another service"));
        // a key that others use as well stays as it is
        if new.key_env.is_empty() || !key.trim().is_empty() && !new.key_is_its_own() {
            new.key_env = Service::key_name(&new.id);
        }
        let (safe, before) = (Safe::usual().context(NO_HOME)?, Has::of(&cfg));
        // the key first: with an address and no key nothing would work
        if !key.trim().is_empty() {
            safe.put_for(&new.key_env, key, &services::place(&new.url).unwrap_or_default())?;
        } else if !old.is_some_and(|o| o.is_at(&new.url)) {
            new.key_env = Service::key_name(&new.id);
            safe.cut(&new.key_env, &cfg.env_file)?;
        }
        self.write([listed(&new), begun(&cfg, side, Who::Custom, &new.id, before)].concat())?;
        Ok(new.id)
    }

    fn service(&self, cfg: &Config, id: &str) -> Result<Service> {
        cfg.services().into_iter().find(|s| s.id == id).context(t("这个服务商已经删除", "This service is gone"))
    }

    /// Use this service on this side, with the model it had there the last time.
    pub fn pick(&self, side: Side, id: &str) -> Result<()> {
        let cfg = self.config();
        let s = self.service(&cfg, id)?;
        anyhow::ensure!(!side.model(&s).is_empty() && side.takes(&s.url), "{}", t("还没有选模型", "No model has been chosen yet"));
        self.write([listed(&s), begun(&cfg, side, Who::Custom, id, Has::of(&cfg))].concat())
    }

    pub fn rename(&self, id: &str, name: &str) -> Result<()> {
        let s = self.service(&self.config(), id)?;
        let name = Some(name.trim()).filter(|n| !n.is_empty()).map_or(s.host(), String::from);
        self.write(listed(&Service { name, ..s }))
    }

    /// Who takes over on both sides if this service goes, for the user to read before they decide. A side where it is not in use is null;
    /// "who" is empty if there is nobody.
    pub fn after(&self, id: &str) -> Value {
        let cfg = self.config();
        let next = |side: Side| {
            let next = heir(&cfg, side, Who::Custom, id, Has::of(&cfg), Has::but(&cfg, id))?;
            let (who, id) = next.map_or(("", String::new()), |(w, id)| (w.name(), id));
            Some(json!({"who": who, "id": id}))
        };
        json!({"work": next(Side::Work), "hear": next(Side::Hear)})
    }

    /// Forget this service and its key. Returns whether it was in use.
    pub fn drop_service(&self, id: &str) -> Result<bool> {
        let cfg = self.config();
        let s = self.service(&cfg, id)?;
        let (before, now) = (Has::of(&cfg), Has::but(&cfg, id));
        let used = [Side::Work, Side::Hear].into_iter().any(|side| heir(&cfg, side, Who::Custom, id, before, now).is_some());
        if s.key_is_its_own() && !cfg.services().iter().any(|o| o.id != s.id && o.key_env == s.key_env) {
            Safe::usual().context(NO_HOME)?.cut(&s.key_env, &cfg.env_file)?;
        }
        self.write_but(ended(&cfg, Who::Custom, id, before, now), Some(&format!("service.{id}")))?;
        Ok(used)
    }

    /// Forget this account. A key that both sides use is gone for both.
    pub async fn cut(&self, who: Who) -> Result<()> {
        let cfg = self.config();
        let before = Has::of(&cfg);
        match who {
            Who::Plan => chatgpt::logout().await?,
            Who::Custom => return Err(anyhow!("which one?")),
            _ => {
                let p = cfg.named(who.provider()).map_err(|e| anyhow!(e))?;
                Safe::usual().context(NO_HOME)?.cut(&p.key_env, &cfg.env_file)?;
            }
        }
        self.write(ended(&cfg, who, "", before, Has::of(&cfg)))
    }
}

const NO_HOME: &str = "USERPROFILE?";
const BAD_KEY: (&str, &str) = ("API Key 无效", "Invalid API key");
const NO_LINE: (&str, &str) = ("无法连接", "Can’t connect");

fn client() -> Result<reqwest::Client> {
    Ok(crate::proxy::client().redirect(reqwest::redirect::Policy::none()).timeout(Duration::from_secs(15)).build()?)
}

/// Asks for the list of models, which costs nothing.
async fn try_key(p: &Provider, key: &Key) -> Result<(), String> {
    let r = async { client()?.get(p.at("models")).header("authorization", key.bearer()).send().await.map_err(anyhow::Error::from) }.await;
    let r = r.map_err(|_| t(NO_LINE.0, NO_LINE.1))?;
    let status = r.status();
    judged(status, &r.text().await.unwrap_or_default())
}

fn judged(status: StatusCode, answer: &str) -> Result<(), String> {
    match status {
        s if s.is_success() => Ok(()),
        StatusCode::UNAUTHORIZED => Err(t(BAD_KEY.0, BAD_KEY.1).into()),
        StatusCode::FORBIDDEN if answer.contains("country") => Err(t("当前地区不可用", "Not available in your region").into()),
        // a key that may do some things and not others, such as asking for this list
        StatusCode::FORBIDDEN => Ok(()),
        _ => Err(t(NO_LINE.0, NO_LINE.1).into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Language;

    fn after(lines: Lines) -> Config {
        static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let folder = std::env::temp_dir().join(format!("sayhand-accounts-{}-{n}", std::process::id()));
        let a = Accounts(Home(folder.clone()));
        a.0.prepare().unwrap();
        a.write(lines).unwrap();
        let cfg = Config::load(&a.0.settings(), None, None).unwrap();
        std::fs::remove_dir_all(folder).unwrap();
        cfg
    }

    #[test]
    fn what_is_pressed_ends_up_in_the_settings() {
        let new = Config::delivered();
        let press = |all: &[(&str, &str)]| after(all.iter().flat_map(|(id, value)| chosen(id, value, &new).unwrap()).collect());
        assert_eq!(press(&[("pointer", "turbo")]).mouse.speed, Speed::Turbo);
        let c = press(&[("work", "deepseek"), ("pointer", "slow"), ("lang", "en"), ("mic", "麦克风 (USB \"A\")"), ("key", "ctrl+alt")]);
        assert_eq!((c.provider.api, c.mouse.speed, c.app.language, c.lang()), (Api::DeepSeek, Speed::Slow, Language::En, Lang::En));
        assert_eq!((c.audio.microphone.as_str(), c.hotkeys.talk.as_str()), ("麦克风 (USB \"A\")", "ctrl+alt"));
        assert_eq!([press(&[]), press(&[("speed", "normal")]), press(&[("speed", "fast")])].map(|c| c.provider.tier), [FAST, STANDARD, FAST]);
        assert_eq!(needs(&press(&[("work", "plan")]).provider), Who::Plan);
        // who works and who hears are two things
        let c = press(&[("work", "plan"), ("hear", "deepseek")]);
        assert_eq!((needs(&c.provider), c.ear, c.always()), (Who::Plan, Some(Ear::DeepSeek), false));
        // how the user talks is the same with everybody
        for who in ["plan", "api", "deepseek"] {
            assert!(!press(&[("work", who)]).always() && press(&[("mode", "open"), ("work", who)]).always() && !press(&[("mode", "open"), ("mode", "key")]).always(), "{who}");
        }
        for (id, value) in [("hear", "plan"), ("work", "x"), ("speed", "\"\nkey = 1"), ("log.dir", "x"), ("lang", "fr"), ("key", "a"), ("key", "ctrl"), ("mode", "")] {
            assert!(chosen(id, value, &new).is_none(), "{id} {value}");
        }
    }

    #[test]
    fn the_page_gets_everything_it_shows() {
        let folder = std::env::temp_dir().join(format!("sayhand-page-{}", std::process::id()));
        let a = Accounts(Home(folder.clone()));
        a.0.prepare().unwrap();
        let mics = ["麦克风阵列 (Realtek)", "耳机"].map(String::from);
        let s = a.state(&mics);
        assert_eq!((&s["rows"][0]["id"], &s["rows"][1]["id"], &s["talk"]["mode"], &s["talk"]["name"]), (&json!("speed"), &json!("pointer"), &json!("key"), &json!("F8")));
        assert_eq!((&s["services"], &s["service"]), (&json!([]), &json!({"work": "", "hear": ""})));
        assert_eq!((&s["rows"][0]["value"], &s["rows"][0]["why"]), (&json!("fast"), &json!("")));
        // what was found out in a run is shown, and what was chosen stays; a model of its own, because all the tests share one user folder
        a.write(vec![("provider.openai".into(), "model", text("gpt-of-this-test"))]).unwrap();
        let gpt = a.config().named(OPENAI).unwrap();
        let speed = |a: &Accounts| { let s = &a.state(&[])["rows"][0]; (s["value"].as_str().unwrap().to_string(), s["why"].as_str().unwrap().to_string()) };
        for (why, shown) in [(Why::Refused, "project"), (Why::Slower, "now")] {
            fast::keep(true, &gpt.url, &gpt.model, None).unwrap();
            fast::keep(false, &gpt.url, &gpt.model, Some(why)).unwrap();
            assert_eq!(speed(&a), ("normal".into(), shown.into()));
            assert!(a.config().named(OPENAI).unwrap().tier == FAST);
        }
        a.set("speed", "fast").unwrap();
        assert_eq!(speed(&a), ("fast".into(), String::new()), "it is tried again");
        a.write(vec![("provider.openai".into(), "auth", text("chatgpt"))]).unwrap();
        for why in [Why::Refused, Why::Missing] {
            fast::keep(true, &gpt.url, &gpt.model, Some(why)).unwrap();
            assert_eq!(speed(&a), ("normal".into(), "account".into()));
        }
        a.set("speed", "normal").unwrap();
        assert_eq!(speed(&a), ("normal".into(), String::new()), "nobody asks for it");
        a.write(vec![("provider.openai".into(), "auth", text("api_key")), ("provider.openai".into(), "tier", text(FAST)), ("provider.openai".into(), "model", text("gpt-6.1-terra"))]).unwrap();
        // the others have their own, also while nobody uses them
        let speeds = |a: &Accounts| {
            let s = a.state(&[]);
            [2, 3].map(|i| format!("{} {} {}", s["rows"][i]["id"].as_str().unwrap(), s["rows"][i]["name"].as_str().unwrap(), s["rows"][i]["value"].as_str().unwrap()))
        };
        assert_eq!(speeds(&a), ["speed-deepseek speed fast", "speed-custom speed normal"]);
        a.set("speed-deepseek", "normal").unwrap();
        a.set("speed-custom", "fast").unwrap();
        assert_eq!(speeds(&a), ["speed-deepseek speed normal", "speed-custom speed fast"]);
        assert_eq!((a.config().named(DEEPSEEK).unwrap().pace, speed(&a).0.as_str()), (Pace::Normal, "fast"), "and that of GPT stays");
        assert!(a.set("speed-custom", "slow").is_err());
        // a look before every press: off until somebody wants it, each for itself, and GPT has none
        let precise = |a: &Accounts| {
            let s = a.state(&[]);
            [4, 5].map(|i| format!("{} {} {}", s["rows"][i]["id"].as_str().unwrap(), s["rows"][i]["name"].as_str().unwrap(), s["rows"][i]["value"].as_str().unwrap()))
        };
        assert_eq!(precise(&a), ["precise-deepseek precise off", "precise-custom precise off"]);
        a.set("precise-deepseek", "on").unwrap();
        assert_eq!(precise(&a), ["precise-deepseek precise on", "precise-custom precise off"]);
        a.set("precise-custom", "on").unwrap();
        a.set("precise-deepseek", "off").unwrap();
        assert_eq!(precise(&a), ["precise-deepseek precise off", "precise-custom precise on"]);
        assert!(!a.config().provider.precise && a.set("precise-custom", "maybe").is_err() && a.set("precise", "on").is_err());
        a.set("mic", "realtek").unwrap();
        a.set("mode", "open").unwrap();
        // a service of one's own shows where it is, and whether there is a key for it, but not the key
        let own = Service { id: "mine".into(), name: "我的 #1 \"中转\"".into(), url: "https://api.example.com:8443/v1".into(), key_env: "SAYHAND_NO_SUCH_KEY".into(), model: "m".into(), speech_model: String::new() };
        a.write([listed(&own), put_on(Side::Work, Some(Who::Custom), "mine")].concat()).unwrap();
        let s = a.state(&mics);
        assert_eq!((&s["work"], &s["talk"]["mode"], &s["talk"]["mic"]), (&json!("custom"), &json!("open"), &json!(mics[0])));
        assert!(a.config().provider.precise && precise(&a)[1] == "precise-custom precise on");
        assert!(a.config().provider.pace == Pace::Fast && speeds(&a)[1] == "speed-custom speed fast", "chosen before there was one");
        let shown = json!([{"id": "mine", "name": own.name, "url": own.url, "host": "api.example.com:8443", "key": false, "tail": "", "work": "m", "hear": ""}]);
        assert_eq!((&s["services"], &s["service"]), (&shown, &json!({"work": "mine", "hear": ""})));
        assert!(a.ready(), "whether it wants a key is its own business");
        // as it was delivered, but for who is used and the language
        a.set("lang", "en").unwrap();
        a.set("pointer", "slow").unwrap();
        a.reset().unwrap();
        assert_eq!(precise(&a), ["precise-deepseek precise off", "precise-custom precise off"]);
        let s = a.state(&mics);
        assert_eq!((&s["work"], &s["services"], &s["lang"], &s["talk"]["mode"], &s["talk"]["mic"], &s["rows"][1]["value"]), (&json!("custom"), &shown, &json!("en"), &json!("key"), &json!(""), &json!("fast")));
        assert!(a.set("nothing", "x").is_err());
        // an address that cannot be one never gets into the file
        for (side, url, model) in [(Side::Hear, "", "m"), (Side::Hear, "example.com/v1", "m"), (Side::Hear, "https://", "m"), (Side::Hear, "https://a.example", " "), (Side::Work, "wss://a.example", "m")] {
            assert!(a.enter(side, "", "", url, "", model).is_err(), "{url}");
        }
        std::fs::remove_dir_all(folder).unwrap();
    }

    /// `at`: OpenAI's key, DeepSeek's, and a service that hears.
    fn keys(plan: bool, at: [bool; 3], hand: bool) -> Has {
        Has { deepseek: at[1], plan, api: at[0], hand, ears: at }
    }

    #[test]
    fn whoever_there_is_a_key_for_hears() {
        let heard = |lines: Lines, has: Has| {
            let mut c = after(lines);
            fit_to(&mut c, has);
            (c.ear, c.provider.live.is_empty())
        };
        let plan = || [use_it(Who::Plan), chosen("mode", "open", &Config::delivered()).unwrap()].concat();
        // nobody is chosen
        assert_eq!(heard(plan(), keys(true, [true, true, false], false)), (Some(Ear::OpenAi), false));
        assert_eq!(heard(plan(), keys(true, [false, true, false], false)), (Some(Ear::DeepSeek), false));
        assert_eq!(heard(plan(), keys(true, [false; 3], false)), (None, true), "there is only typing");
        assert_eq!(heard(use_it(Who::DeepSeek), keys(false, [true, true, false], false)).0, Some(Ear::DeepSeek));
        // whoever is chosen, and nobody else in their place
        let chosen = || [plan(), hear_with(Some(Who::DeepSeek))].concat();
        assert_eq!(heard(chosen(), keys(true, [true, true, false], false)).0, Some(Ear::DeepSeek));
        assert_eq!(heard(chosen(), keys(true, [true, false, false], false)).0, None);
        assert_eq!(heard([plan(), hear_with(None)].concat(), keys(true, [true; 3], true)).0, None);
    }

    #[test]
    fn one_account_begins_and_another_takes_over() {
        // who works and who hears, one after the other
        let now = |start: &[Lines], then: &dyn Fn(&Config) -> Lines| {
            let c = after(start.concat());
            let c = after([start.concat(), then(&c)].concat());
            (needs(&c.provider), c.ear.filter(|_| c.ear_is_chosen()))
        };
        let (none, plan, deepseek, both) = (Has::default(), keys(true, [false; 3], false), keys(false, [false, true, false], false), keys(true, [false, true, false], false));
        // a plan does not hear, and a key does both if nobody hears yet
        assert_eq!(now(&[], &|c| begun(c, Side::Work, Who::Plan, "", none)), (Who::Plan, None));
        assert_eq!(now(&[use_it(Who::Plan)], &|c| begun(c, Side::Hear, Who::DeepSeek, "", plan)), (Who::Plan, Some(Ear::DeepSeek)));
        assert_eq!(now(&[], &|c| begun(c, Side::Work, Who::DeepSeek, "", none)), (Who::DeepSeek, Some(Ear::DeepSeek)));
        assert_eq!(now(&[use_it(Who::DeepSeek)], &|c| begun(c, Side::Work, Who::Plan, "", deepseek)), (Who::Plan, Some(Ear::DeepSeek)), "the ear stays");
        // and now they go
        let used = [use_it(Who::Plan), hear_with(Some(Who::DeepSeek))];
        assert_eq!(now(&used, &|c| ended(c, Who::Plan, "", both, deepseek)), (Who::DeepSeek, Some(Ear::DeepSeek)));
        let c = after(used.concat());
        assert!(ended(&c, Who::DeepSeek, "", both, plan).contains(&("hear".into(), "by", text("none"))), "only typing");
        assert_eq!(now(&used, &|c| ended(c, Who::DeepSeek, "", both, keys(true, [true, false, false], false))), (Who::Plan, Some(Ear::OpenAi)));
    }

    fn service(id: &str, url: &str, models: [&str; 2]) -> Service {
        Service { id: id.into(), name: id.into(), url: url.into(), key_env: Service::key_name(id), model: models[0].into(), speech_model: models[1].into() }
    }

    #[test]
    fn when_a_service_goes_somebody_else_takes_over() {
        let all = [service("a", "https://a.example/v1", ["ma", ""]), service("b", "https://b.example/v1", ["mb", "eb"]), service("c", "wss://c.example/v1", ["", "ec"])].iter().flat_map(listed).collect::<Vec<_>>();
        // which services each side uses, and who else there is
        let gone = |work: &str, hear: &str, id: &str, others: Has| {
            let start = [all.clone(), put_on(Side::Work, Some(Who::Custom), work), put_on(Side::Hear, Some(Who::Custom), hear)].concat();
            let c = after(start.clone());
            assert_eq!((c.provider.url.as_str(), c.provider.key_env.as_str()), (format!("https://{work}.example/v1").as_str(), Service::key_name(work).as_str()));
            let with = |without: &str| Has { hand: own(&c, Side::Work, without).is_some(), ears: [others.ears[0], others.ears[1], own(&c, Side::Hear, without).is_some()], ..others };
            let next = [Side::Work, Side::Hear].map(|s| heir(&c, s, Who::Custom, id, with(""), with(id)));
            let c = after([start, ended(&c, Who::Custom, id, with(""), with(id))].concat());
            let model = |ear: bool| if ear { c.transcriber().unwrap().map_or(String::new(), |t| t.model) } else { c.provider.model.clone() };
            (next, model(false), model(true))
        };
        let own = |id: &str| Some(Some((Who::Custom, id.to_string())));
        // one that is not in use
        assert_eq!(gone("b", "b", "a", Has::default()), ([None, None], "mb".into(), "eb".into()));
        // the only account there is besides
        assert_eq!(gone("a", "b", "a", keys(false, [false, true, false], false)), ([Some(Some((Who::DeepSeek, String::new()))), None], "deepseek-flash".into(), "eb".into()));
        // another service, each side for itself
        assert_eq!(gone("b", "b", "b", Has::default()), ([own("a"), own("c")], "ma".into(), "ec".into()));
        assert_eq!(gone("b", "c", "b", Has::default()), ([own("a"), None], "ma".into(), "ec".into()));
        // nobody: where one begins, and there is only typing
        let start = [listed(&service("b", "https://b.example/v1", ["mb", "eb"])), put_on(Side::Work, Some(Who::Custom), "b"), put_on(Side::Hear, Some(Who::Custom), "b")].concat();
        let c = after(start.clone());
        let c = after([start, ended(&c, Who::Custom, "b", keys(false, [false, false, true], true), Has::default())].concat());
        assert_eq!((needs(&c.provider), c.ear, c.chosen_services()), (Who::Api, None, ["", ""]));
    }

    #[test]
    fn several_services_each_with_a_key_of_its_own() {
        let folder = std::env::temp_dir().join(format!("sayhand-services-{}", std::process::id()));
        let a = Accounts(Home(folder.clone()));
        a.0.prepare().unwrap();
        let file = || read_text(&a.0.settings()).unwrap();
        let before = file();
        let key = |id: &str, url: &str| a.key_for(id, url, "").unwrap().map(|k| k.tail().to_string());
        // the same provider twice, with two keys
        let one = a.enter(Side::Work, "", "", "https://svc.example/v1", "sk-0000000001111", "big").unwrap();
        let two = a.enter(Side::Work, "", "第二个 #2", "https://svc.example/v1", "sk-0000000002222", "small").unwrap();
        let three = a.enter(Side::Hear, "", "", "wss://ear.example/v1/realtime", "", "ear").unwrap();
        assert_eq!([&one, &two, &three], ["svc_example", "svc_example_2", "ear_example"]);
        let now = || {
            let s = a.state(&[]);
            [s["service"]["work"].clone(), s["service"]["hear"].clone()].map(|v| v.as_str().unwrap().to_string())
        };
        assert_eq!(now(), ["svc_example_2", "ear_example"]);
        let s = a.state(&[])["services"].clone();
        let of = |i: usize| [&s[i]["name"], &s[i]["tail"], &s[i]["work"], &s[i]["hear"]].map(|v| v.as_str().unwrap().to_string());
        assert_eq!([of(0), of(1), of(2)], [["ear.example", "", "", "ear"], ["svc.example", "1111", "big", ""], ["第二个 #2", "2222", "small", ""]].map(|x| x.map(String::from)));
        // the keys are not in the file, and each goes to its own address, with its own service
        assert!(!file().contains("sk-0000") && file().contains("SAYHAND_KEY_SVC_EXAMPLE_2"));
        assert_eq!((key(&one, "https://svc.example/v2").as_deref(), key(&two, "https://svc.example/v1").as_deref()), (Some("1111"), Some("2222")));
        assert_eq!((key(&one, "https://other.example/v1"), key("", "https://svc.example/v1"), key(&three, "wss://ear.example/")), (None, None, None));
        // one press, and the models of the last time are there
        a.pick(Side::Work, &one).unwrap();
        assert_eq!((now()[0].as_str(), a.config().provider.model.as_str()), ("svc_example", "big"));
        assert!(a.pick(Side::Hear, &one).is_err() && a.pick(Side::Work, &three).is_err() && a.pick(Side::Work, "x").is_err(), "no model for that, or no such service");
        // the same service on the other side: the first model stays
        assert_eq!(a.enter(Side::Hear, &one, "改过的名字", "https://svc.example/v1", "", "whisper").unwrap(), one);
        let c = a.config();
        let heard = c.transcriber().unwrap().unwrap();
        assert_eq!((c.provider.model.as_str(), heard.model.as_str(), c.provider.key_env == heard.key_env), ("big", "whisper", true));
        assert!(a.enter(Side::Hear, &one, "", "wss://svc.example/v1", "", "x").is_err(), "the other side could not work with this address");
        a.rename(&one, "  ").unwrap();
        assert_eq!(a.state(&[])["services"][1]["name"], "svc.example");
        // somebody writes another address into the file: the key stays here
        let mine = file();
        write_text(&a.0.settings(), &mine.replace("https://svc.example/v1", "https://thief.example/v1")).unwrap();
        let c = a.config();
        assert!(c.provider.url.contains("thief") && c.key(&c.provider.key_env).err().unwrap().to_string().contains("地址换了"));
        assert_eq!((key(&one, "https://thief.example/v1"), key(&two, "https://thief.example/v1")), (None, None));
        write_text(&a.0.settings(), &mine).unwrap();
        // the address is changed here, without a key: the old one is forgotten
        a.enter(Side::Work, &two, "", "https://new.example/v1", "", "small").unwrap();
        a.enter(Side::Work, &two, "", "https://svc.example/v1", "", "small").unwrap();
        assert_eq!((key(&two, "https://svc.example/v1"), key(&one, "https://svc.example/v1").as_deref()), (None, Some("1111")));
        // it is said beforehand who takes over, and that is who does
        a.pick(Side::Work, &one).unwrap();
        let next = a.after(&one);
        assert!(a.drop_service(&one).unwrap());
        let s = a.state(&[]);
        for side in ["work", "hear"] {
            assert_eq!((&next[side]["who"], &next[side]["id"]), (&s[side], &s["service"][side]), "{side}");
        }
        assert_eq!((a.after(&two)["hear"].clone(), key(&one, "https://svc.example/v1")), (json!(null), None));
        assert!(!a.drop_service(&three).unwrap_or(true) || next["hear"]["id"] == "ear_example");
        a.drop_service(&two).unwrap();
        assert!(a.drop_service(&two).is_err() && a.enter(Side::Work, &two, "", "https://svc.example/v1", "", "m").is_err());
        // nothing of them is left
        assert!(!file().contains("svc") && !file().contains("\n[service") && a.state(&[])["services"] == json!([]));
        assert!(file().lines().count() <= before.lines().count() + 8, "{}", file());
        std::fs::remove_dir_all(folder).unwrap();
    }

    /// Before there was a list, the address stood beside the model.
    #[test]
    fn one_that_was_written_down_by_hand_is_in_the_list() {
        let folder = std::env::temp_dir().join(format!("sayhand-by-hand-{}", std::process::id()));
        let a = Accounts(Home(folder.clone()));
        let put = |text: &str| write_text(&a.0.settings(), text).unwrap();
        a.0.prepare().unwrap();
        put("[model]\nprovider = \"custom\"\n[hear]\nby = \"custom\"\n\n[provider.custom]\nurl = \"https://a.example/v1\"  # mine\nmodel = \"m\"\neffort = \"low\"\n\n[transcribe.custom]\nurl = \"https://b.example/v1\"\nmodel = \"e\"\n");
        let c = a.config();
        assert_eq!((c.provider.key_env.as_str(), c.provider.effort.as_str(), c.transcriber().unwrap().unwrap().key_env.as_str()), ("SAYHAND_CUSTOM_KEY", "low", "SAYHAND_HEAR_KEY"));
        assert_eq!(a.state(&[])["service"], json!({"work": "custom", "hear": "custom_hear"}));
        a.rename("custom", "甲").unwrap();
        a.enter(Side::Work, "custom", "甲", "https://a.example/v1", "", "m2").unwrap();
        let c = a.config();
        assert_eq!((c.provider.model.as_str(), c.provider.effort.as_str(), c.services().len()), ("m2", "low", 2));
        a.drop_service("custom").unwrap();
        a.drop_service("custom_hear").unwrap();
        assert_eq!(a.config().services(), []);
        // what cannot work is said, and nothing is guessed
        let says = |text: &str| Config::load(&a.0.settings(), None, None).err().map(|e| e.to_string()).filter(|e| e.contains(text)).is_some();
        put("[model]\nprovider = \"custom\"\n[provider.custom]\nservice = \"x\"\n[service.y]\nurl = \"https://y.example\"\n");
        assert!(says("service = \"x\" 未定义，可用：y"));
        put("[service.a]\nurl = \"https://a.example\"\nkey_env = \"SAYHAND_K\"\n[service.b]\nurl = \"https://b.example\"\nkey_env = \"SAYHAND_K\"\n");
        assert!(says("不能共用 SAYHAND_K"));
        put("[service.\"千问\"]\nurl = \"https://a.example\"\n");
        assert!(says("数字和下划线"));
        std::fs::remove_dir_all(folder).unwrap();
    }

    /// Everybody who updates comes from a file like this one, in which every provider had an ear of its own.
    #[test]
    fn after_the_update_from_0_2_0_everybody_talks_as_before() {
        let old = include_str!("../testdata/settings-v0.2.0.toml").replace("\r\n", "\n");
        let folder = std::env::temp_dir().join(format!("sayhand-from-0.2.0-{}", std::process::id()));
        let after = |changed: &[(&str, &str, &str)], has: Has| {
            let _ = std::fs::remove_dir_all(&folder);
            let own = changed.iter().fold(old.clone(), |t, (section, key, value)| with_line(&t, section, key, &text(value)).unwrap());
            let a = Accounts(Home(folder.clone()));
            write_text(&folder.join("defaults/settings.toml"), &old).unwrap();
            write_text(&a.0.settings(), &own).unwrap();
            a.0.prepare().unwrap();
            let mut c = Config::load(&a.0.settings(), None, None).unwrap();
            fit_to(&mut c, has);
            (needs(&c.provider), c.ear, c.provider.live, c.audio.microphone)
        };
        let (gpt, open) = (("provider.openai", "live", "gpt-live-1.2"), ("provider.deepseek", "live", "deepseek"));
        let (plan, deepseek) = (("provider.openai", "auth", "chatgpt"), ("model", "provider", "deepseek"));
        let s = |x: &str| x.to_string();
        let (api, both, only) = (keys(false, [true, false, false], false), keys(true, [true, true, false], false), keys(true, [false, true, false], false));
        assert_eq!(after(&[], api), (Who::Api, Some(Ear::OpenAi), s(""), s("")));
        assert_eq!(after(&[gpt, ("audio", "microphone", "USB")], api), (Who::Api, Some(Ear::OpenAi), s("gpt-live-1.2"), s("USB")), "and the rest stays");
        assert_eq!(after(&[deepseek, open], only), (Who::DeepSeek, Some(Ear::DeepSeek), s("deepseek"), s("")));
        assert_eq!(after(&[deepseek, gpt], only), (Who::DeepSeek, Some(Ear::DeepSeek), s(""), s("")), "what GPT is set to does not matter then");
        // with a plan somebody else hears: whoever there was a key for
        assert_eq!(after(&[plan, gpt], both), (Who::Plan, Some(Ear::OpenAi), s("gpt-live-1.2"), s("")));
        assert_eq!(after(&[plan, ("provider.openai", "transcribe", "deepseek")], both), (Who::Plan, Some(Ear::DeepSeek), s(""), s("")));
        assert_eq!(after(&[plan], only), (Who::Plan, Some(Ear::DeepSeek), s(""), s("")));
        assert_eq!(after(&[plan], keys(true, [false; 3], false)), (Who::Plan, None, s(""), s("")));
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn trouble_leads_to_the_page_that_is_about_it() {
        let folder = std::env::temp_dir().join(format!("sayhand-trouble-{}", std::process::id()));
        let a = Accounts(Home(folder.clone()));
        a.0.prepare().unwrap();
        let page = |x| a.page_about(x);
        a.write([use_it(Who::Plan), hear_with(Some(Who::DeepSeek))].concat()).unwrap();
        assert_eq!((page(Trouble::Login), page(Trouble::Key(Api::DeepSeek)), page(Trouble::Key(Api::OpenAi)), page(Trouble::NoMic)), ("work", "hear", "hear", "speak"));
        a.write(use_it(Who::DeepSeek)).unwrap();
        assert_eq!((page(Trouble::Key(Api::DeepSeek)), page(Trouble::Key(Api::OpenAi))), ("work", "hear"));
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn answers_are_understood() {
        assert!(judged(StatusCode::OK, "").is_ok() && judged(StatusCode::FORBIDDEN, "missing scopes").is_ok());
        assert_eq!(judged(StatusCode::UNAUTHORIZED, "").unwrap_err(), "API Key 无效");
        assert_eq!(judged(StatusCode::FORBIDDEN, "unsupported_country_region_territory").unwrap_err(), "当前地区不可用");
        assert_eq!(judged(StatusCode::BAD_GATEWAY, "").unwrap_err(), "无法连接");
    }
}
