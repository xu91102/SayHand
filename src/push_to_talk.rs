//! The microphone is only open while the user holds a key, or they type a line. All of it is meant for us. As long as the key is held it is the
//! same as with a microphone that is always open: what they say is written down while they say it, whoever is at work hears of it at once, and
//! after a pause it is taken for what it is. That the key is still down says nothing about whether more is to come. Letting it go does: that was
//! all, so nobody has to wait for a pause, and what had been decided without the last words is not begun any more.
use super::*;
use crate::transcriber::{self, Transcriber};
use crate::console_input::Typed;
use std::sync::atomic::AtomicBool;

/// How the user's words get here.
pub enum Hearing {
    /// A model listens all the time, also while the executor is at work. All that comes from it is `ListenEv`: one of another maker needs a
    /// module like `listener` that sends these, and a place here.
    Always { live: crate::config::Live, key: crate::key::Key, http: reqwest::Client },
    /// The microphone is open all the time, and what is said is written down at every pause: see `open_mic`.
    Open(Arc<Transcriber>),
    /// It is open while a key is held. Without anybody to write down what is said, the user can only type.
    Held(Option<Arc<Transcriber>>),
}

/// The end of the last word may still be on its way when the key is let go.
const TAIL: Duration = Duration::from_millis(300);
/// Nobody says anything in so short a time: the user has only tapped the key.
const TAP: Duration = Duration::from_millis(400);
/// Whoever opened the microphone with a button has said all of it when nothing more comes for so long.
const THROUGH: Duration = Duration::from_secs(4);
const NOTHING_SAID: Duration = Duration::from_secs(12);
/// Something is as loud as a voice, but no words come of it.
const ONLY_NOISE: Duration = Duration::from_secs(25);
/// A refusal is short. "不要发给他，发给小王" is not one, although it begins like it.
const REFUSAL: usize = 6;

/// One press of the key, or one typed line, until the words are passed on. They are passed on in the order in which they were begun.
pub(super) struct Talk {
    id: u64,
    since: Instant,
    typed: bool,
    /// Goes off when the key is let go; dropped if the words are not wanted any more.
    held: Option<oneshot::Sender<()>>,
    /// The microphone delivers. Whatever is said before that is lost.
    open: bool,
    /// What was said, or what to tell the user instead.
    words: Option<Result<String, String>>,
    /// What is written down while the user is still talking.
    so_far: String,
    /// When the last word of that was spoken.
    pub(super) ended: Instant,
    /// Somebody is speaking, or what they said is not written down yet.
    more: bool,
    /// So much of that is known to the task already.
    passed: String,
    /// The last thing they have said is that all of it should stop.
    pub(super) stop: Option<Instant>,
}

/// How the reasons begin why there are no words. The user may have changed the language since.
const NO_SOUND: (&str, &str) = ("麦克风没有声音", "No sound from the microphone");
const NO_MIC: (&str, &str) = ("无法打开麦克风", "Could not open the microphone");
const NOT_WRITTEN: (&str, &str) = ("转写失败", "Could not write it down");

/// What became of a recording that nobody could write down, so that the user need not say it again.
pub type Unwritten = Option<Arc<Vec<i16>>>;

/// Record from now until the key is let go. None: it is not wanted any more. `along` gets every sound as it comes, and `over` says when no
/// more words are to come than those that are there.
async fn record(source: Source, on: impl Fn(AudioEv) + Send + 'static, mut let_go: oneshot::Receiver<()>, over: &AtomicBool, along: mpsc::UnboundedSender<Vec<i16>>) -> Option<Result<Vec<i16>, String>> {
    let ((tx, mut rx), (open, mut opened)) = (mpsc::unbounded_channel(), oneshot::channel());
    // opening a microphone takes a moment, and nothing else should wait for it
    std::thread::spawn(move || drop(open.send(audio::start(&source, tx, on))));
    let (mut sound, mut mic, mut until) = (vec![], None, None);
    loop {
        tokio::select! {
            r = &mut opened, if mic.is_none() => match r {
                Ok(Ok(c)) => mic = Some(c),
                Ok(Err(e)) => return Some(Err(ui::t(format!("无法打开麦克风：{e:#}"), format!("Could not open the microphone: {e:#}")))),
                Err(_) => return Some(Err(ui::t("无法打开麦克风", "Could not open the microphone").into())),
            },
            Some(c) = rx.recv() => {
                sound.extend(&c);
                let _ = along.send(c);
            }
            wanted = &mut let_go, if until.is_none() => match wanted {
                Ok(()) => {
                    over.store(true, Ordering::Relaxed);
                    until = Some(Instant::now() + if transcriber::over(&sound, TAIL) { Duration::ZERO } else { TAIL });
                }
                Err(_) => return None,
            },
            _ = tokio::time::sleep_until(until.unwrap_or_else(Instant::now).into()), if until.is_some() => return Some(Ok(sound)),
        }
    }
}

/// What comes after `known` in `words`, whatever has become of the punctuation. None: the words before it are not the same any more.
pub(super) fn rest<'a>(words: &'a str, known: &str) -> Option<&'a str> {
    if let Some(r) = words.strip_prefix(known) {
        return Some(r);
    }
    let (mut said, mut at) = (words.char_indices().filter(|c| c.1.is_alphanumeric()), 0);
    for k in known.chars().filter(|c| c.is_alphanumeric()) {
        let (i, c) = said.next()?;
        if !c.to_lowercase().eq(k.to_lowercase()) {
            return None;
        }
        at = i + c.len_utf8();
    }
    let r = &words[at..];
    Some(if known.ends_with(char::is_alphanumeric) { r } else { r.trim_start_matches(|c: char| !c.is_alphanumeric()) })
}

impl Agent {
    /// Every sentence has an end that is told, and there is no doubt whom it was meant for.
    pub(super) fn whole(&self) -> bool {
        self.quiet || matches!(self.hearing, Hearing::Held(_))
    }

    /// The same, and no more words are to come before the user holds the key again.
    pub(super) fn all_there(&self) -> bool {
        self.whole() && !self.key_is_down()
    }

    /// A voice can be heard, or what it said is not written down yet. A key that is held down is no voice.
    pub(super) fn speaking(&self) -> bool {
        self.coming || self.talks.iter().any(|t| t.words.is_none() && t.more)
    }

    /// The user is talking, or what they said is being written down.
    pub(super) fn listening(&self) -> bool {
        !self.talks.is_empty()
    }

    /// The key is down and the microphone is open: the user can talk.
    pub(super) fn recording(&self) -> bool {
        self.talks.iter().any(|t| t.held.is_some() && t.open)
    }

    pub(super) fn key_is_down(&self) -> bool {
        self.talks.iter().any(|t| t.held.is_some())
    }

    pub(super) fn mic_is_open(&mut self) {
        self.talks.iter_mut().filter(|t| t.held.is_some()).for_each(|t| t.open = true);
    }

    /// How to say something, for the user.
    pub(super) fn how_to_talk(&self) -> String {
        let typing = if ui::has_front() { "输入" } else { "在终端输入" };
        match &self.hearing {
            Hearing::Held(Some(_)) => format!("按住 {} 说话或{typing}", keys::pretty(&self.cfg.hotkeys.talk)),
            Hearing::Held(None) => typing.into(),
            Hearing::Always { .. } | Hearing::Open(_) => "持续聆听".into(),
        }
    }

    /// How to say yes or no, for the user; and what else would do.
    pub(super) fn how_to_answer(&self) -> (String, &'static str) {
        match &self.hearing {
            Hearing::Held(Some(_)) => (format!("按住 {} 说", keys::pretty(&self.cfg.hotkeys.talk)), "（或输入）"),
            Hearing::Held(None) => ("在终端输入".into(), ""),
            Hearing::Always { .. } | Hearing::Open(_) => ("说".into(), ""),
        }
    }

    pub(super) fn listening_line(&self) -> String {
        let begun = self.talks.iter().rev().find(|t| t.held.is_some()).map(|t| (t.open, t.since.elapsed().as_secs()));
        let line = match begun {
            Some((false, _)) => "○ 正在打开麦克风".into(),
            Some((_, s)) => format!("● 录音 {s} 秒 {}", self.monitor.volume()),
            None if self.listening() => "… 转写中".into(),
            None if self.typing.is_empty() => format!("○ {}", self.how_to_talk()),
            None => return format!("› {}", ui::tail(&self.typing, 40)),
        };
        if self.paused.is_some() { format!("‖ 已暂停  {line}") } else { line }
    }

    /// There is nobody to connect to, so the session is there at once.
    pub(super) fn open_whole(&mut self, s: &mut Session) {
        s.up = true;
        self.fresh = self.opts.sim.is_none().then(Instant::now);
        if let Hearing::Held(Some(transcriber)) = &self.hearing {
            match transcriber.along(&self.ledger) {
                Some(a) => a.warm(),
                None => {
                    let transcriber = transcriber.clone();
                    tokio::spawn(async move { transcriber.warm().await });
                }
            }
        }
        say!("● 已开始，{}", self.how_to_talk());
    }

    /// The key went down or up.
    pub(super) fn on_talk(&mut self, down: bool) {
        self.by_hand = None;
        // the last press ends here too if nobody saw the key go up
        for t in &mut self.talks {
            if let Some(h) = t.held.take() {
                let _ = h.send(());
            }
        }
        let Hearing::Held(transcriber) = &self.hearing else { return };
        if !down {
            return;
        }
        let Some(transcriber) = transcriber.clone() else { return };
        self.off = false;
        if self.session.is_none() {
            self.open_session();
            if self.session.is_none() {
                return;
            }
        }
        let ((held, let_go), tx, so_far) = (oneshot::channel(), self.tx.clone(), self.tx.clone());
        let (source, ledger, log, by) = (self.opts.source.clone(), self.ledger.clone(), self.log.clone(), transcriber.clone());
        self.write_down(transcriber, Some(held), move |id| async move {
            let ((to, sound), over) = (mpsc::unbounded_channel(), Arc::new(AtomicBool::new(false)));
            let coming = { let to = so_far.clone(); move |more| drop(to.send(Ev::Speaks(id, more))) };
            let so_far = move |s: SoFar| if !s.words.is_empty() { drop(so_far.send(Ev::SoFar(id, s))) };
            let words = async {
                let Some(line) = by.along(&ledger) else { return open_mic::along(by.clone(), sound, over.clone(), ledger.clone(), log.clone(), (so_far, coming)).await };
                // word by word, so whoever goes on speaking is heard anyway
                let said = line.write(sound, move |words| so_far(SoFar { words, ended: Instant::now(), more: false })).await;
                by.went_along(said.is_ok());
                match said {
                    Ok(s) => {
                        log.ev("written_along", json!({"ms": s.ms, "seconds": s.seconds, "text": log.private(&s.text), "before": s.before.map(|b| log.private(&b))}));
                        Some(s.text)
                    }
                    Err(e) => {
                        log.ev("written_along", json!({"error": format!("{e:#}")}));
                        None
                    }
                }
            };
            let recorded = record(source, move |e| drop(tx.send(Ev::Audio(e))), let_go, &over, to);
            tokio::pin!(words, recorded);
            let (r, words) = tokio::select! {
                r = &mut recorded => {
                    let r = r?;
                    let words = if r.is_ok() { words.await } else { None };
                    (r, words)
                }
                // it failed, so the whole recording is written down later
                w = &mut words => (recorded.await?, w),
            };
            Some(r.map(|sound| (sound, words.filter(|t| !t.is_empty()))))
        });
    }

    /// The button beside the line was pressed: the user wants to be heard without holding a key.
    pub(super) fn open_by_hand(&mut self) {
        match &self.hearing {
            Hearing::Held(Some(_)) if !self.key_is_down() => {
                self.on_talk(true);
                self.by_hand = self.key_is_down().then(|| (Instant::now(), false));
            }
            Hearing::Held(_) => {}
            _ => self.on_guard(GuardEv::Session(true)),
        }
    }

    /// Then nobody lets go of anything either.
    pub(super) fn closes_by_itself(&mut self, now: Instant) {
        let Some((mut at, mut spoke)) = self.by_hand else { return };
        if !self.key_is_down() {
            self.by_hand = None;
            return;
        }
        if self.last_voice > at || self.recording() && self.monitor.voice() {
            (at, spoke) = (now, true);
        }
        self.by_hand = Some((at, spoke));
        let written = self.talks.iter().any(|t| t.held.is_some() && !t.so_far.is_empty());
        if now - at > if spoke { THROUGH } else { NOTHING_SAID } || now.saturating_duration_since(self.last_voice) > ONLY_NOISE {
            if spoke && (written || now - at > THROUGH) { self.on_talk(false) } else { self.on_no_talk() }
        }
    }

    /// The keys to talk with were the beginning of a shortcut for another program.
    pub(super) fn on_no_talk(&mut self) {
        // whoever has said something by then has only let go of them in another way
        if self.talks.iter().any(|t| t.held.is_some() && !t.so_far.is_empty()) {
            return self.on_talk(false);
        }
        self.talks.retain(|t| t.held.is_none());
        self.pass_on();
    }

    /// A recording instead of the microphone: the key is held for as long as it lasts.
    pub(super) fn play(&mut self) {
        if matches!(self.opts.source, Source::Wav(_)) && self.opts.autostart {
            self.on_talk(true);
        }
    }

    pub(super) fn talk_begins(&mut self, typed: bool, held: Option<oneshot::Sender<()>>, words: Option<Result<String, String>>) -> u64 {
        let (id, now) = (self.next_id(), Instant::now());
        self.talks.push_back(Talk { id, since: now, typed, held, open: false, words, so_far: String::new(), ended: now, more: false, passed: String::new(), stop: None });
        id
    }

    /// `sound`: the recording, and the words if they are known by then.
    fn write_down<S>(&mut self, transcriber: Arc<Transcriber>, held: Option<oneshot::Sender<()>>, sound: impl FnOnce(u64) -> S)
    where
        S: Future<Output = Option<Result<(Vec<i16>, Option<String>), String>>> + Send + 'static,
    {
        let (id, since) = (self.talk_begins(false, held, None), Instant::now());
        let sound = sound(id);
        self.last_voice = since;
        self.log.ev("talk", json!({"id": id}));
        let (tx, ledger, log, again) = (self.tx.clone(), self.ledger.clone(), self.log.clone(), self.unwritten.take());
        let key = keys::pretty(&self.cfg.hotkeys.talk);
        tokio::spawn(async move {
            let (words, left) = match sound.await {
                // not wanted any more, but what was left from before still is
                None => (Err(String::new()), again),
                Some(Err(e)) => (Err(e), again),
                Some(Ok((_, Some(words)))) => (Ok(words), None),
                Some(Ok((sound, None))) => {
                    let (spoken, silent) = (transcriber::speaks(&sound), audio::peak(&sound) == 0.0);
                    match again.filter(|_| !spoken).or_else(|| spoken.then(|| Arc::new(sound))) {
                        None if since.elapsed() < TAP + TAIL => (Err(ui::t(format!("录音过短，请按住 {key} 说完再松开"), format!("Too short. Hold {key} while you speak"))), None),
                        None if silent => (Err(ui::t(NO_SOUND.0, NO_SOUND.1).into()), None),
                        None => (Err(ui::t(concat!("未检测到语音，可用 ", env!("CARGO_PKG_NAME"), " mic 检查麦克风"), concat!("Nothing heard. ", env!("CARGO_PKG_NAME"), " mic checks the microphone")).into()), None),
                        Some(sound) => match transcriber.write_down(&sound, &ledger, &log).await {
                            Ok(t) if t.is_empty() => (Err(ui::t("未识别出文字", "No words recognized").into()), None),
                            Ok(t) => (Ok(t), None),
                            Err(e) => (Err(ui::t(format!("转写失败：{e}\n  录音已保留，短按 {key} 重试"), format!("Could not write it down: {e}\n  The recording is kept. Tap {key} to try again"))), Some(sound)),
                        },
                    }
                }
            };
            let _ = tx.send(Ev::Written(id, words, left));
        });
    }

    /// The key is held, and this much is written down.
    pub(super) fn on_so_far(&mut self, id: u64, s: SoFar) {
        let Some(t) = self.talks.iter_mut().find(|t| t.id == id && t.words.is_none()) else { return };
        t.stop = rest(&s.words, &t.passed).is_some_and(phrases::ends_in_stop).then_some(s.ended);
        (t.so_far, t.ended, t.more) = (s.words, s.ended, s.more);
        self.last_voice = Instant::now();
        self.follow();
    }

    /// The key is held, and somebody speaks or has stopped speaking.
    pub(super) fn on_speaks(&mut self, id: u64, more: bool) {
        let first = self.talks.front().map(|t| t.id);
        let Some(t) = self.talks.iter_mut().find(|t| t.id == id && t.words.is_none()) else { return };
        t.more = more;
        if first == Some(id) && !t.passed.is_empty() {
            self.task.open = more;
        }
        if more {
            self.last_voice = Instant::now();
        }
    }

    /// What the user has said so far belongs to the task at once: whoever is at work hears of it with the next question, and if nobody is,
    /// what is clear can begin.
    fn follow(&mut self) {
        // what answers a question is no new wish: see `alone`
        if self.session.is_none() || self.confirm.is_some() {
            return;
        }
        let (paused, idle) = (self.paused.map(|(t, _)| t), self.acting.is_none());
        let Some(t) = self.talks.front_mut().filter(|t| t.words.is_none() && t.stop.is_none()) else { return };
        // whoever takes the mouse while talking goes on when they have said it
        if paused.is_some_and(|p| p > t.since) {
            return;
        }
        let Some(new) = rest(&t.so_far, &t.passed).filter(|n| n.contains(char::is_alphanumeric) && !(idle && phrases::is_finished(n))) else { return };
        // what follows a "stop" is a new task, and does not begin with the full stop
        let new = if self.task.heard.is_empty() { new.trim_start_matches(|c: char| c.is_whitespace() || "，。！？、；,.!?;".contains(c)) } else { new };
        let (first, new, now, (ended, more)) = (t.passed.is_empty(), new.to_string(), Instant::now(), (t.ended, t.more));
        t.passed = t.so_far.clone();
        self.log.ev("said_so_far", json!({"text": self.log.private(&new)}));
        self.stopped = false;
        self.go_on_again();
        self.take_in(&new, first, Some((ended, more)));
        self.task.unseen.get_or_insert(now);
        self.task.silence_looks = 0;
        if phrases::turned_around(&new, new.len()) {
            self.task.thinks_anew();
            if self.acting.is_some() || !self.flights.is_empty() {
                self.log.ev("turned_around", json!({}));
                self.interrupt();
                self.halted = true;
            }
        }
        self.ask_quick(false);
        // word by word that would be a question for every word; there it goes by the pauses and by the time
        if !matches!(&self.hearing, Hearing::Held(Some(t)) if t.along(&self.ledger).is_none()) {
            return;
        }
        let at_work = self.acting.is_some() || self.marking.is_some();
        if at_work || self.flights.values().any(|f| !f.quick && f.ahead.is_none()) {
            // whoever is at work sees them with the next picture, and whoever has nothing to do is asked again at once
            self.dirty |= !at_work;
            return;
        }
        // whoever has paused has said something that can be taken for what it is. And where nobody is asked on the side, the model sees for
        // itself whether that is enough
        if !more || !self.asks_who_is_meant() {
            if !self.go_ahead(self.task.heard.len()) {
                self.ask("speech");
            }
            return;
        }
        // the answer takes longer than finding out whether it is wanted, so both are asked at once
        if self.cfg.provider.ahead {
            let before = self.counter;
            self.ask("speech");
            self.flights.iter_mut().filter(|(id, f)| **id > before && !f.quick).for_each(|(_, f)| f.ahead = Some(vec![]));
        }
        let Some(hold) = self.ledger.hold(&self.cfg.provider.model, &self.cfg.provider.tier, 0) else { return };
        let (vision, tx, t) = (self.vision.clone(), self.tx.clone(), self.talks.front().expect("found above"));
        let (id, len, words) = (t.id, t.passed.len(), t.passed.clone());
        tokio::spawn(async move {
            let clear = vision.clear(&words, hold).await;
            let _ = tx.send(Ev::Clear(id, len, clear));
        });
    }

    /// Nobody has to let go of the key first to make it stop, but there may be more to the sentence.
    pub(super) fn stops_while_talking(&mut self, now: Instant) {
        if self.confirm.is_some() {
            return;
        }
        let Some(t) = self.talks.front_mut().filter(|t| t.held.is_some() && t.stop.is_some_and(|s| now - s >= PHRASE_SETTLED)) else { return };
        (t.stop, t.passed) = (None, t.so_far.clone());
        say!("■ 已停止");
        self.stop_task(SAID_STOP);
    }

    /// Nor to answer a question or to say that it is over: words that stand alone count after the same short pause as with a microphone that is
    /// always open.
    pub(super) fn alone(&mut self, now: Instant) {
        let teaching = self.teaching();
        let Some(t) = self.talks.front_mut().filter(|t| t.held.is_some() && !t.more && t.stop.is_none() && now.saturating_duration_since(t.ended) >= PHRASE_SETTLED) else { return };
        let Some(new) = rest(&t.so_far, &t.passed).filter(|n| n.contains(char::is_alphanumeric)).map(String::from) else { return };
        let Some(c) = &self.confirm else {
            if phrases::is_finished(&new) && self.acting.is_none() && !teaching {
                t.passed = t.so_far.clone();
                self.stop_task("用户结束");
            }
            return;
        };
        // it came up while the user was talking about something else
        if t.ended < c.since {
            return;
        }
        let letters = new.chars().filter(|c| c.is_alphanumeric()).count();
        if phrases::is_confirm(&new) {
            t.passed = t.so_far.clone();
            self.answer(true, CONFIRMED);
        } else if phrases::is_refusal(&new) && letters <= REFUSAL {
            t.passed = t.so_far.clone();
            self.answer(false, "the user refused");
            self.task.ends();
        } else if letters > REFUSAL {
            self.answer(false, "the user did not confirm and said something else");
            self.follow();
        }
    }

    fn go_on_again(&mut self) {
        if self.paused.take().is_some() {
            self.log.ev("resume", json!({}));
            say!("▶ 继续");
        }
    }

    /// Whether so much of what the user is saying is enough to begin with.
    pub(super) fn on_clear(&mut self, id: u64, len: usize, clear: Result<bool, String>) {
        let current = self.talks.front().is_some_and(|t| t.id == id && t.passed.len() == len);
        self.log.ev("clear", json!({"clear": clear.as_ref().ok(), "error": clear.as_ref().err(), "current": current}));
        if !current {
            return;
        }
        // whoever has paused meanwhile has said something that can be taken for what it is
        if clear != Ok(true) && self.task.open {
            return self.drop_flights(|f| f.ahead.is_some());
        }
        if !self.go_ahead(self.task.heard.len()) {
            self.ask("speech");
        }
    }

    /// The answer to the first `len` bytes, asked for ahead of time, may do what it wants to do. False: there is none.
    pub(super) fn go_ahead(&mut self, len: usize) -> bool {
        self.drop_flights(|f| f.ahead.is_some() && f.known.heard < len);
        let Some((id, f)) = self.flights.iter_mut().find(|(_, f)| f.ahead.is_some()) else { return false };
        // at most the end of the sentence has come since then
        f.known.heard = self.task.heard.len();
        let (id, kept) = (*id, f.ahead.take());
        if f.why == AHEAD {
            // from here on it is a question like any other
            self.task.unseen = None;
            self.task.wait_anew();
        }
        for (size, e) in kept.into_iter().flatten() {
            self.on_model(id, size, e);
        }
        true
    }

    /// Words become part of the task. `first`: they begin a new line. `held`: so is the key; when the last of them was spoken, and whether
    /// somebody goes on speaking.
    fn take_in(&mut self, words: &str, first: bool, held: Option<(Instant, bool)>) {
        let (t, now) = (&mut self.task, Instant::now());
        let ended = held.map_or(now, |h| h.0);
        if first && !t.heard.is_empty() {
            t.heard.push('\n');
        }
        if words.contains(char::is_alphanumeric) {
            self.laps.words(ended, ended);
        }
        t.heard += words;
        // whoever adds something still needs the plan that is not made yet
        t.think &= t.finished.is_none();
        (t.last_heard, t.touched, t.finished) = (ended, now, None);
        (t.engaged, t.addressed, t.open, t.whole) = (true, 1.0, held.is_some_and(|h| h.1), held.is_none());
        self.spoken_to();
        self.announce();
    }

    pub(super) fn on_written(&mut self, id: u64, words: Result<String, String>, left: Unwritten) {
        if left.is_some() {
            self.unwritten = left;
        }
        // stopped in the meantime
        let Some(t) = self.talks.iter_mut().find(|t| t.id == id) else { return };
        (t.held, t.words) = (None, Some(words));
        self.pass_on();
    }

    pub(super) fn on_typed(&mut self, t: Typed) {
        match t {
            Typed::Sofar(s) => self.typing = s,
            Typed::Line(words) => {
                if self.session.is_none() {
                    // whoever has switched the listening off does not want the microphone because of a typed line
                    let off = self.off;
                    self.quiet = !self.whole();
                    self.reopen = None;
                    self.task.whole = true;
                    self.open_session();
                    self.off = off;
                }
                if self.session.is_some() {
                    self.talk_begins(true, None, Some(Ok(words)));
                    self.pass_on();
                }
            }
        }
    }

    /// Words go on in the order in which they were said.
    fn pass_on(&mut self) {
        while let Some(t) = self.talks.pop_front_if(|t| t.held.is_none() && t.words.is_some()) {
            match t.words {
                Some(Ok(words)) => {
                    say!("{}：{words}", if t.typed { "输入" } else { "语音" });
                    self.on_said(&words, t.since, &t.passed);
                }
                Some(Err(why)) => {
                    self.task.open = false;
                    self.drop_flights(|f| f.ahead.is_some());
                    say!("！{why}");
                    match self.what_is_wrong(&why) {
                        Some(x) => self.trouble(x),
                        // the first sentence says it, the others are for the terminal
                        None => ui::note(why.split(['，', '：', '\n', '.', ':']).next().unwrap_or(&why)),
                    }
                }
                None => {}
            }
            if !t.typed && matches!(self.opts.source, Source::Wav(_)) {
                self.wav_ended = Some(Instant::now());
            }
        }
        // the next one may have begun already
        self.follow();
    }

    /// Why nothing could be written down, if the user can do something about it.
    fn what_is_wrong(&self, why: &str) -> Option<Trouble> {
        let begins = |(zh, en): (&str, &str)| why.starts_with(zh) || why.starts_with(en);
        match () {
            _ if begins(NO_SOUND) => Some(Trouble::Silent),
            _ if begins(NO_MIC) => Some(Trouble::NoMic),
            _ if begins(NOT_WRITTEN) => Trouble::of(why, self.ears()),
            _ => None,
        }
    }

    /// What the user has said may change everything: the step being done is finished, but nothing else that was decided without these words
    /// is begun. Drawing and writing on the screen goes on, for it is in nobody's way.
    fn stand_still(&mut self) {
        if let Some(a) = &mut self.acting {
            a.closed = true;
        }
        if self.marking.is_some() {
            return;
        }
        if let Some(a) = self.acting.as_mut().filter(|a| a.running.is_some()) {
            let (flight, rest) = (a.flight, std::mem::take(&mut a.queue));
            if !rest.is_empty() {
                self.leave_out(flight, rest, true);
            }
            return self.announce();
        }
        self.drop_for(overtaken::WORDS, |_| true);
        self.acting = None;
        (self.dirty, self.held) = (false, None);
    }

    /// A question that has to wait until there is a picture.
    pub(super) fn put_off(&mut self, why: &'static str) {
        // new words count more than whatever else there was to ask
        if self.put_off != Some("speech") {
            self.put_off = Some(why);
        }
    }

    /// The newest picture, unless it is from before the session was opened.
    pub(super) fn picture(&self) -> Option<Arc<Frame>> {
        self.store.latest().filter(|f| self.fresh.is_none_or(|t| f.at >= t))
    }

    /// A whole sentence, meant for us. `since`: when the user began it. `passed`: how much of it the task knows already.
    fn on_said(&mut self, words: &str, since: Instant, passed: &str) {
        let now = Instant::now();
        (self.last_voice, self.stopped) = (now, false);
        self.log.ev("said", json!({"text": self.log.private(words)}));
        self.task.open = false;
        // written down in another way after a failure, it may not be the same any more; then all of it is told
        let new = rest(words, passed);
        let (first, new) = (passed.is_empty() || new.is_none(), new.unwrap_or(words));
        // a question that came up while the user was talking about something else is not answered by it
        let unseen = self.confirm.as_ref().is_some_and(|c| c.since > since);
        let answers = self.confirm.is_some() && !unseen;
        if !answers && phrases::ends_in_stop(new) {
            say!("■ 已停止");
            return self.stop_task(SAID_STOP);
        }
        let over = !answers && phrases::is_finished(words) && self.acting.is_none();
        if over && !self.teaching() {
            return self.stop_task("用户结束");
        }
        // nothing decided before these words may still be carried out if the request is turning around
        if !answers && phrases::turned_around(words, new.len()) {
            self.task.thinks_anew();
            if self.acting.is_some() || !self.flights.is_empty() {
                self.log.ev("turned_around", json!({}));
                self.interrupt();
                self.halted = true;
                self.unname();
            }
        }
        // all of it was known while the user was still talking
        if !first && !new.contains(char::is_alphanumeric) && self.confirm.is_none() && !over {
            return self.all_said(new);
        }
        let local = self.cfg.app.local_apps && self.opts.execute && self.opts.sim.is_none() && passed.is_empty()
            && self.task.heard.is_empty() && self.task.steps.is_empty() && self.acting.is_none() && self.paused.is_none()
            && self.confirm.is_none() && self.marking.is_none() && self.flights.is_empty() && self.talks.is_empty();
        self.stand_still();
        self.take_in(new, first, None);
        if local && let Some(app) = crate::local_router::command(words) && let Some(frame) = self.picture() {
            self.look_up_what_is_kept();
            if !self.kept.any() {
                let id = self.next_id();
                let basis = Basis { frame, foreground: self.foreground(), marks: self.ink.watch.rev(), insist: false };
                self.start_acting(id, basis, Some((app, self.task.heard.len())));
                self.log.ev("local_app", json!({"id": id}));
                self.begin(Action::OpenApp { name: app.name.into() }, String::new(), None, false);
                return;
            }
        }
        if answers {
            if phrases::is_confirm(words) {
                return self.answer(true, CONFIRMED);
            }
            if phrases::is_refusal(words) && words.chars().filter(|c| c.is_alphanumeric()).count() <= REFUSAL {
                self.answer(false, "the user refused");
                self.task.finished = Some(now);
                return;
            }
            self.answer(false, "the user did not confirm and said something else");
        } else if unseen {
            self.answer(false, "not confirmed: the user was saying something else when the question came up");
        }
        self.go_on_again();
        // A full question follows unless the user just finished. Keep the words-only
        // path when it is the only way to clear existing marks.
        if over || !self.lean_requests() {
            self.ask_quick(false);
        }
        if over {
            // whether the marks can go now is for the model to say
            self.task.finished = Some(now);
            return;
        }
        self.ask("speech");
    }

    /// The key was let go, and no words have come since the task heard of them. What was decided with all of them goes on.
    fn all_said(&mut self, end: &str) {
        let (len, done) = (self.task.heard.len(), self.task.finished.filter(|_| self.task.dealt_with()));
        if self.task.heard.trim().is_empty() {
            // the last of them was "stop"
            return;
        }
        self.take_in(end, false, None);
        if done.is_some() {
            self.task.finished = done;
            return;
        }
        if self.task.answered() && self.flights.values().all(|f| f.quick) {
            // it has said something to all of it, and waits for an answer
            return;
        }
        if self.go_ahead(len) {
            return;
        }
        let t = &self.task;
        let going = self.acting.is_some() || self.marking.is_some() || self.look.is_some() || self.held.is_some() || t.waiting.is_some();
        if t.dealt_with() && going || self.flights.values().any(|f| !f.quick && !f.used && !f.looks() && t.nothing_new(t.since(f.known.heard))) {
            return;
        }
        self.stand_still();
        self.ask("speech");
    }
}
