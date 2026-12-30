//! The model at work is one that the user has brought along: somebody else's service, played on this computer, from the first word to the
//! last step.
use super::*;
use crate::conversation::Line;
use crate::memory::Memory;
use crate::wire::tests::{Asked, Reply, service, stream as lines};
use crate::wire::{Format, Manner, Places, Service};
use std::sync::Mutex;

type Heard = Arc<Mutex<Vec<Asked>>>;

fn answer(delta: Value, why: &str) -> Reply {
    let usage = json!({"prompt_tokens": 1000, "completion_tokens": 20, "cost": 0.002});
    (200, "text/event-stream", lines(&[json!({"id": "a", "choices": [{"delta": delta}]}), json!({"choices": [{"delta": {}, "finish_reason": why}], "usage": usage})]))
}

fn says(text: &str) -> Reply {
    answer(json!({"content": text}), "stop")
}

/// It calls these functions.
fn calls(all: &[(&str, Value)]) -> Reply {
    let all: Vec<_> = all.iter().enumerate().map(|(i, (name, args))| json!({"index": i, "id": format!("{name}-{i}"), "type": "function", "function": {"name": name, "arguments": args.to_string()}})).collect();
    answer(json!({"tool_calls": all}), "tool_calls")
}

fn clicks(all: &[(i32, i32)]) -> Reply {
    calls(&[("act", json!({"steps": all.iter().map(|(x, y)| json!({"do": "click", "x": x, "y": y})).collect::<Vec<_>>()}))])
}

fn wait() -> Reply {
    calls(&[("wait", json!({"for": "user"}))])
}

fn done() -> Reply {
    calls(&[("done", json!({}))])
}

fn replies(text: &str, finished: bool) -> Reply {
    calls(&[("reply", json!({"x": null, "y": null, "size": "auto", "color": "auto", "plate": "auto", "stay": "long", "text": text, "finished": finished}))])
}

fn on(what: &str, small: bool, x: i32, y: i32) -> Reply {
    calls(&[("act", json!({"steps": [{"do": "click", "target": what, "small": small, "x": x, "y": y}]}))])
}

/// It gives these answers to what comes with a picture, one after the other, and this one to everything else.
async fn own(r: &mut Rig, places: Places, script: Vec<Reply>, aside: Reply) -> Heard {
    own_sized(r, (places, false), script, aside).await
}

/// The same; the second of them says whether large pictures arrive there as they are.
async fn own_sized(r: &mut Rig, places: (Places, bool), script: Vec<Reply>, aside: Reply) -> Heard {
    let script = Mutex::new(VecDeque::from(script));
    let (url, asked) = service(move |a| match a.body["tools"].is_array() {
        true => script.lock().unwrap().pop_front().unwrap_or_else(|| (500, "text/plain", "it was not to be asked so often".into())),
        false => aside.clone(),
    })
    .await;
    let file = r.dir.join("settings.toml");
    std::fs::write(&file, format!("[model]\nprovider = \"custom\"\nquick = false\n[provider.custom]\nurl = \"{url}/v1\"\nmodel = \"m\"\n")).unwrap();
    let cfg = Config::load(&file, None, None).unwrap();
    assert_eq!((cfg.provider.api, cfg.provider.small_height), (Api::Custom, 0));
    let found = Service::new(&format!("{url}/v1/chat/completions"), Manner::new(Format::Chat), places, false, 100);
    let (provider, auth, http) = (cfg.provider.clone(), Auth::Key(Key::fake("test")), crate::vision::client().unwrap());
    let line = Line::telling_all(provider.clone(), auth.clone(), r.a.log.clone(), http.clone()).at_service(Some(Arc::new(found)));
    let case = Case { small: false, parts: true, twice: false, whole: true, ..r.a.vision.case };
    r.a.vision = Arc::new(Vision { http, auth, provider, quality: 85, prompts: Arc::new(crate::prompts::Prompts::of(Api::Custom)), case, line: Some(line) });
    r.a.cfg = cfg;
    asked
}

fn questions(asked: &Heard) -> Vec<Value> {
    asked.lock().unwrap().iter().filter(|a| a.path == "/v1/chat/completions").map(|a| a.body.clone()).collect()
}

/// Those with a picture of the whole screen, without the small ones on the side.
fn looking(asked: &Heard) -> Vec<Value> {
    questions(asked).into_iter().filter(|q| q["tools"].as_array().is_some_and(|t| t.len() > 3)).collect()
}

/// The words of the last message.
fn newest(q: &Value) -> String {
    let last = q["messages"].as_array().unwrap().last().unwrap();
    last["content"].as_array().into_iter().flatten().filter_map(|c| c["text"].as_str()).collect::<Vec<_>>().join("\n")
}

fn roles(q: &Value) -> Vec<&str> {
    q["messages"].as_array().unwrap().iter().map(|m| m["role"].as_str().unwrap()).collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_model_that_counts_in_thousandths_presses_the_right_place() {
    let mut r = held("own-thousandths", None);
    let asked = own(&mut r, Places::Thousandths, vec![clicks(&[(500, 500), (1000, 0)]), calls(&[("done", json!({}))])], says("")).await;
    r.type_in("点一下中间，再点右上角");
    let did = r.until("the end", |r| r.a.task.finished.is_some()).await;
    assert_eq!((did.len(), did[0].as_str()), (2, "click(960, 540)"), "{did:?}");
    let (x, y) = did[1].trim_start_matches("click(").trim_end_matches(')').split_once(", ").unwrap();
    assert!((1918..1920).contains(&x.parse::<i32>().unwrap()) && y == "0", "still on the screen: {did:?}");
    let q = questions(&asked);
    assert_eq!(q.len(), 2);
    assert!(newest(&q[0]).contains("Screen now, 1000x1000 pixels"), "{}", newest(&q[0]));
    assert!(q[0]["messages"].to_string().contains("data:image/jpeg;base64,"));
    // what it said before comes back the way it said it, with what became of it right behind
    assert_eq!((roles(&q[0]), roles(&q[1])), (vec!["system", "user"], vec!["system", "user", "assistant", "tool", "user"]));
    let m = &q[1]["messages"];
    assert_eq!((&m[2]["tool_calls"][0]["id"], &m[3]["tool_call_id"]), (&json!("act-0"), &json!("act-0")));
    assert!(m[3]["content"].as_str().unwrap().contains("done") && m[1] == q[0]["messages"][1], "and nothing before it has changed");
    assert!((r.a.ledger.spent().0 - 0.004).abs() < 1e-9, "it says itself what it costs");
}

/// The quicker of two answers is done, the other one is not, and the conversation goes on as if there had been only one.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn at_the_fast_speed_each_question_goes_out_twice_and_is_done_once() {
    let mut r = held("own-fast", None);
    let (click, end) = (clicks(&[(500, 500)]), calls(&[("done", json!({}))]));
    let asked = own(&mut r, Places::Thousandths, vec![click.clone(), click, end.clone(), end], says("")).await;
    assert!(r.a.cfg.provider.one_by_one() && !r.a.cfg.provider.twice, "unless the user wants it otherwise");
    (r.a.cfg.provider.pace, r.a.cfg.provider.twice) = (crate::config::Pace::Fast, true);
    let both = async |n: usize| {
        for _ in 0..400 {
            if questions(&asked).len() >= n {
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        panic!("{} instead of {n}", questions(&asked).len());
    };
    r.type_in("点一下中间");
    both(2).await;
    assert_eq!(r.until("the end", |r| r.a.task.finished.is_some()).await, ["click(960, 540)"]);
    both(4).await;
    let q = questions(&asked);
    assert!(q.len() == 4 && q[0]["messages"] == q[1]["messages"] && q[2]["messages"] == q[3]["messages"]);
    assert_eq!(roles(&q[2]), ["system", "user", "assistant", "tool", "user"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_model_that_counts_in_pixels_gets_a_picture_that_nobody_makes_smaller() {
    for (large, (w, h)) in [(false, crate::crops::for_anybody(1920, 1080, 1.0)), (true, crate::crops::TRIED)] {
        let mut r = held(&format!("own-pixels-{large}"), None);
        let asked = own_sized(&mut r, (Places::Pixels, large), vec![clicks(&[(w as i32 / 2, h as i32 / 2)]), calls(&[("done", json!({}))])], says("")).await;
        r.type_in("点一下中间");
        let did = r.until("the end", |r| r.a.task.finished.is_some()).await;
        let middle = crate::frame::to_native(w as i32 / 2, h as i32 / 2, (w, h), (1920, 1080));
        assert_eq!(did, [format!("click({}, {})", middle.0, middle.1)]);
        assert!((middle.0 - 960).abs() < 3 && (middle.1 - 540).abs() < 3, "{middle:?}");
        assert!(newest(&questions(&asked)[0]).contains(&format!("Screen now, {w}x{h} pixels")));
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn one_that_only_writes_is_told_once_and_then_taken_at_its_word() {
    let mut r = held("own-writes", None);
    let script = vec![clicks(&[(500, 500)]), says("我已经点了中间。"), says("中间已经点好了。"), says("现在是三点。"), says("我来点。"), calls(&[("done", json!({}))])];
    let asked = own(&mut r, Places::Thousandths, script, says("")).await;
    r.type_in("点一下中间");
    r.until("the end", |r| r.a.task.finished.is_some()).await;
    let q = questions(&asked);
    assert_eq!(q.len(), 3, "{}", r.written());
    assert!(!newest(&q[1]).contains("只写了文字") && newest(&q[2]).contains("只写了文字"), "{}", newest(&q[2]));
    assert_eq!(r.a.task.steps.last().unwrap().words.as_deref(), Some("中间已经点好了。"), "the user gets to read it");
    // from then on a plain answer is one
    r.type_in("现在几点");
    r.until("the answer", |r| r.a.task.steps.iter().any(|s| s.words.as_deref() == Some("现在是三点。"))).await;
    assert!(questions(&asked).len() == 4 && r.a.task.finished.is_some(), "{}", r.written());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn what_it_does_not_take_any_more_is_left_out_from_then_on() {
    let mut r = held("own-changed", None);
    let refusal = (400, "application/json", json!({"error": {"message": "tool_choice 'required' is not supported"}}).to_string());
    let asked = own(&mut r, Places::Thousandths, vec![refusal, clicks(&[(500, 500)]), calls(&[("done", json!({}))])], says("")).await;
    r.type_in("点一下中间");
    assert_eq!(r.until("the end", |r| r.a.task.finished.is_some()).await.len(), 1);
    let forced: Vec<bool> = questions(&asked).iter().map(|q| q["tool_choice"] == "required").collect();
    assert_eq!(forced, [true, false, false], "the user has noticed nothing: {}", r.written());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_task_that_takes_a_plan_is_thought_about_first() {
    let mut r = held("own-hard", None);
    let done = || calls(&[("done", json!({}))]);
    let asked = own(&mut r, Places::Thousandths, vec![done(), done(), done()], says("是")).await;
    r.type_in("查一下明天去上海的高铁，挑最便宜的那班");
    r.until("the end", |r| r.a.task.finished.is_some()).await;
    let q = questions(&asked);
    let small = q.iter().find(|q| q["tools"].is_null()).expect("a small question of its own");
    assert!(small.to_string().contains("他说：查一下明天去上海的高铁") && !small.to_string().contains("image"), "{small}");
    assert!(r.written().contains("\"hard\":true") && r.written().contains("\"think\":true"), "{}", r.written());
    // the plain question that was given up for it may arrive after it
    assert!(q.iter().any(|q| q["tools"].is_array() && newest(q).contains("先把整条路想一遍")));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn what_came_of_it_is_written_down_once_it_is_over() {
    let mut r = held("own-note", None);
    let m = Memory::at(&r.dir.join("kept"), 7);
    r.a.kept = Kept::new(Some(m.clone()));
    let places: Vec<(i32, i32)> = (1..=5).map(|n| (n * 100, 300)).collect();
    let asked = own(&mut r, Places::Thousandths, vec![clicks(&places), calls(&[("done", json!({}))]), calls(&[("change", json!({"remove": [], "add": []}))])], says("<think>嗯</think>三家报价填进了 报价.xlsx。")).await;
    r.type_in("把三家的报价填进表里");
    r.until("the end", |r| r.a.task.finished.is_some()).await;
    r.a.end_task("完成");
    r.until("the note", |r| !r.a.kept.pending()).await;
    let q = questions(&asked);
    // two for the work, one about the user's words and one about what was done, in whichever order
    let of = |what: &str| q.iter().filter(|q| q.to_string().contains(what)).collect::<Vec<_>>();
    let ([last], [words]) = (&of("助手做的，按先后")[..], &of("用户刚才说的：")[..]) else { panic!("{q:?}") };
    assert_eq!((q.len(), last["tools"].is_null()), (4, true), "a question of its own, without the conversation");
    assert!(!words.to_string().contains("image") && !words.to_string().contains("click"), "{words}");
    assert!(last.to_string().contains("用户说的：把三家的报价填进表里") && !last.to_string().contains("image"), "{last}");
    let today = chrono::Local::now().date_naive();
    assert!(m.told(today, today, today).contains("三家报价填进了 报价.xlsx"), "{}\n{}", m.told(today, today, today), r.written());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn it_is_not_waited_for_as_long_as_on_the_bad_day_it_was_tried() {
    let mut r = held("own-pace", None);
    own(&mut r, Places::Thousandths, vec![calls(&[("done", json!({}))])], says("")).await;
    let slow = Service::new(&r.a.vision.line.as_ref().unwrap().service().unwrap().address, Manner::new(Format::Chat), (Places::Thousandths, false), false, 12_511);
    let v = Arc::make_mut(&mut r.a.vision);
    v.line = v.line.take().map(|l| l.at_service(Some(Arc::new(slow))));
    let usual = Duration::from_millis(2500);
    assert_eq!(r.a.vision.silence(usual), Duration::from_millis(50_044));
    r.type_in("点一下中间");
    r.until("the end", |r| r.a.task.finished.is_some()).await;
    assert!(r.a.vision.silence(usual) < Duration::from_secs(10), "one answer has shown that it is quicker");
}

const ASKED_AGAIN: &str = "就停下来等他了";
const NEW_WORDS: &str = "是你做这件事的时候他说的";
const CROSS: &str = "小红十字";

/// A greeting while the key is still down: nobody has to let go of it first, and nobody is left without an answer.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_pause_is_a_pause_although_the_key_is_held() {
    let mut r = held_in_pieces("own-held");
    let asked = own(&mut r, Places::Thousandths, vec![wait(), replies("你好，要做什么？", false), wait()], says("")).await;
    let talk = r.press();
    r.so_far(talk, "你好。");
    r.until("the answer", |r| r.log().contains("reply \"") && looking(&asked).len() == 3 && r.a.flights.is_empty()).await;
    let q = looking(&asked);
    let n = newest(&q[0]);
    assert!(n.contains("你好。\nSilence since the last word: ") && !n.contains("said completely") && !n.contains("speaking right now"), "{n}");
    assert!(!n.contains(ASKED_AGAIN) && newest(&q[1]).contains(ASKED_AGAIN), "{}", newest(&q[1]));
    // letting go says nothing new to somebody who has answered all of it
    r.written_down(talk, Ok("你好。"));
    for _ in 0..10 {
        r.a.on_tick();
    }
    assert!(r.whys().is_empty() && looking(&asked).len() == 3, "{:?}", r.whys());
}

/// The model wants to wait although nothing was done and nothing said.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn it_does_not_stop_without_a_word_but_is_asked_only_once() {
    let mut r = held("own-short", None);
    let asked = own(&mut r, Places::Thousandths, vec![clicks(&[(500, 500)]), wait(), wait(), clicks(&[(100, 100)]), done()], says("")).await;
    r.type_in("打开画图，画一座房子");
    r.until("the second wait", |r| r.a.task.pressed > 0 && r.a.flights.is_empty()).await;
    let q = looking(&asked);
    assert!(q.len() == 3 && !newest(&q[1]).contains(ASKED_AGAIN) && newest(&q[2]).contains(ASKED_AGAIN), "its second word counts");
    r.type_in("屋顶用红色");
    r.until("the end", |r| r.a.task.finished.is_some()).await;
    assert_eq!(looking(&asked).len(), 5, "{}", r.written());
}

impl Rig {
    /// The model wants to wait for the user, and what is asked then.
    fn wants_to_wait(&mut self) -> Vec<&'static str> {
        let id = self.flight();
        self.reply(id, Action::Wait { on: WaitFor::User });
        self.end(id);
        self.whys()
    }
}

/// With the texts for a service of the user's own.
fn at_own(name: &str) -> Rig {
    let mut r = held(name, None);
    let v = &r.a.vision;
    r.a.cfg.provider.api = Api::Custom;
    (r.a.cfg.provider.red_cross, r.a.cfg.model.quick) = (true, false);
    r.a.vision = Arc::new(Vision { http: v.http.clone(), auth: v.auth.clone(), provider: v.provider.clone(), quality: v.quality, prompts: Arc::new(crate::prompts::Prompts::of(Api::Custom)), case: v.case, line: v.line.clone() });
    r
}

#[tokio::test]
async fn who_may_stop_without_being_asked_again() {
    // once for the same words, and once more for new ones
    let mut r = at_own("short-once");
    r.type_in("打开画图");
    assert_eq!(r.wants_to_wait(), [STOPS_SHORT]);
    assert!(r.wants_to_wait().is_empty());
    r.type_in("画一座房子");
    assert_eq!(r.wants_to_wait(), [STOPS_SHORT]);
    // the user has called it off, or wants it to wait
    for words in ["算了，不用了", "先等一下"] {
        let mut r = at_own("short-off");
        r.type_in("打开画图");
        r.wants_to_wait();
        r.type_in(words);
        if !r.whys().is_empty() {
            assert!(r.wants_to_wait().is_empty(), "{words}");
        }
    }
    // it has said something to the user, or shown them something
    let mut r = at_own("short-said");
    r.type_in("这是什么");
    r.reply(r.flight(), say_so("一张收据", false));
    assert!(r.wants_to_wait().is_empty(), "{}", r.log());
    // something was agreed on for as long as the user wants
    let mut r = at_own("short-lasting");
    r.type_in("我讲你画");
    r.reply(r.flight(), Action::Task { name: Some("陪着画".into()), lasting: true });
    assert!(r.a.task.lasting && !r.wants_to_wait().contains(&STOPS_SHORT));
    // GPT has no such sentence, so nothing changes for it
    let mut r = held("short-gpt", None);
    r.type_in("打开画图");
    assert!(r.wants_to_wait().is_empty());
}

/// Whoever is at work is told which words are new, and goes on with that and not with an old plan.
#[tokio::test]
async fn new_words_during_the_work_come_first() {
    let mut r = at_own("new-words");
    r.type_in("把这三行加粗");
    assert!(!r.a.notes("speech", false, false).contains(NEW_WORDS), "these are the task itself");
    let id = r.flight();
    r.reply(id, Action::Click { x: 100, y: 100 });
    r.reply(id, Action::Pause { ms: 5000 });
    r.done(true);
    assert!(!r.a.notes("next step", false, false).contains(NEW_WORDS) && !r.a.next.is_spoken());
    let talk = r.press();
    r.so_far(talk, "这一格是什么意思？");
    assert!(r.a.notes("next step", false, false).contains(NEW_WORDS));
    assert!(r.a.next.is_spoken(), "and nobody sits out the pause");
    // once an answer has seen them they are not new any more
    r.written_down(talk, Ok("这一格是什么意思？"));
    r.hands_done(false);
    let id = r.flight();
    r.reply(id, say_so("合计", false));
    r.a.on_model(id, (1920, 1080), ModelEv::End { ms: 1, usage: json!({}), usd: 0.0, tier: String::new(), calls: vec![(String::new(), "reply".into())], tokens: 0, place: None });
    assert!(!r.a.notes("next step", false, false).contains(NEW_WORDS), "{}", r.log());
    // GPT is told nothing else than before
    let mut r = held("new-words-gpt", None);
    r.type_in("把这三行加粗");
    r.reply(r.flight(), Action::Click { x: 100, y: 100 });
    r.done(true);
    r.type_in("这一格是什么意思？");
    assert_eq!(r.a.notes("speech", false, false), "");
}

/// Where the last press went is marked on the next picture only if it may have missed.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_press_that_may_have_missed_is_marked_for_the_model() {
    let mut r = held("own-cross", None);
    let steps = vec![on("列表里的一行", false, 100, 100), on("列表里的一行", false, 200, 200), on("小叉", true, 300, 300), calls(&[("point", json!({"x": 500, "y": 500}))]), clicks(&[(400, 400)]), done()];
    let asked = own(&mut r, Places::Thousandths, steps, says("")).await;
    r.type_in("关掉它");
    let n = r.until("the end", |r| r.a.task.finished.is_some()).await.len();
    let q: Vec<_> = looking(&asked).iter().map(newest).collect();
    // everything had an effect, so only what is small is marked
    assert_eq!((n, q.iter().map(|q| q.contains(CROSS)).collect::<Vec<_>>()), (4, vec![false, false, false, true, false]), "{q:?}");
}

#[tokio::test]
async fn the_mark_is_where_the_press_went_and_only_right_after_it() {
    let mut r = at_own("cross-at");
    let small = |small: bool| Some(Pressed { what: "任务栏上的图标".into(), small, gone: false });
    let press = |r: &mut Rig, y: i32, sm: bool, changed: bool| {
        r.type_in("切过去");
        let id = r.flight();
        r.a.on_model(id, (1920, 1080), ModelEv::Call { action: Action::Click { x: 700, y }, call: String::new(), target: small(sm) });
        r.done(changed);
        r.a.doubtful(&r.a.store.latest().unwrap())
    };
    assert_eq!(press(&mut r, 1000, false, true), None);
    assert_eq!(press(&mut r, 1001, false, false), Some((700, 1001)), "nothing has happened");
    assert_eq!(press(&mut r, 1002, true, true), Some((700, 1002)), "small");
    r.a.cfg.provider.red_cross = false;
    assert_eq!(press(&mut r, 1003, true, false), None, "switched off");
    // that a press on the taskbar was none is known without looking
    r.a.taskbar = |_| Some([0, 1040, 1920, 1080]);
    press(&mut r, 1035, true, true);
    assert!(r.log().contains("this place is not on the taskbar but above it"), "{}", r.log());
    press(&mut r, 1060, true, true);
    assert_eq!(r.log().matches("not on the taskbar").count(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_word_in_a_menu_bar_is_looked_at_once_more_too() {
    for (name, what, twice) in [("bar", "顶部菜单栏的「格式」", true), ("top", "顶上的「格式」菜单", true), ("item", "右键菜单里的「删除」", false), ("button", "顶上的「新建」按钮", false)] {
        let mut all = vec![on(what, false, 500, 500)];
        all.extend(twice.then(|| calls(&[("point", json!({"x": 600, "y": 500}))])));
        all.push(done());
        let mut r = held(&format!("own-menu-{name}"), None);
        own(&mut r, Places::Thousandths, all, says("")).await;
        r.type_in("点一下");
        assert_eq!(r.until("the end", |r| r.a.task.finished.is_some()).await, [if twice { "click(1008, 540)" } else { "click(960, 540)" }], "{what}");
    }
}

/// What the model calls small is looked at once more, enlarged, and that is asked once.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_small_target_is_looked_at_once_more_before_it_is_pressed() {
    let steps = || vec![on("保存图标", true, 500, 500), calls(&[("point", json!({"x": 600, "y": 500}))]), done()];
    let mut r = held("own-twice", None);
    let asked = own(&mut r, Places::Thousandths, steps(), says("")).await;
    r.type_in("存一下");
    let did = r.until("the end", |r| r.a.task.finished.is_some()).await;
    // a tenth of 480 pixels to the right of the middle
    assert_eq!(did, ["click(1008, 540)"]);
    let q = questions(&asked);
    assert!(q.len() == 3 && q[1].to_string().contains("要点的是：保存图标"), "{}", q.len());
    // no clear answer: the first look counts
    let mut all = steps();
    all[1] = calls(&[("point", json!({"x": 6000, "y": 500}))]);
    let mut r = held("own-twice-none", None);
    own(&mut r, Places::Thousandths, all, says("")).await;
    r.type_in("存一下");
    assert_eq!(r.until("the end", |r| r.a.task.finished.is_some()).await, ["click(960, 540)"]);
}

/// Something else would be pressed, so the model is told and looks again. If it is certain all the same, it may.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn what_is_not_there_when_enlarged_is_not_pressed() {
    let no = || calls(&[("not_here", json!({}))]);
    let point = || calls(&[("point", json!({"x": 500, "y": 500}))]);
    let row = |at: i32| calls(&[("act", json!({"steps": [{"do": "click", "target": "写字的地方", "small": false, "x": 100, "y": 100}, {"do": "click", "target": "保存图标", "small": true, "x": at, "y": 500}, {"do": "type_text", "text": "好"}]}))]);
    // it was somewhere else
    let mut r = held("own-gone", None);
    let asked = own(&mut r, Places::Thousandths, vec![on("保存图标", true, 500, 500), no(), on("保存图标", true, 700, 500), point(), done()], says("")).await;
    r.type_in("存一下");
    assert_eq!(r.until("the end", |r| r.a.task.finished.is_some()).await, ["click(1344, 540)"]);
    let q = looking(&asked);
    assert!(q[1].to_string().contains("not carried out: enlarged, that place does not show “保存图标”"), "{}", q[1]);
    assert!(r.a.task.trouble == 0 && r.a.task.not_there.is_empty());
    // it is certain
    let mut r = held("own-gone-certain", None);
    own(&mut r, Places::Thousandths, vec![on("保存图标", true, 500, 500), no(), on("保存图标", true, 503, 500), no(), done()], says("")).await;
    r.type_in("存一下");
    let did = r.until("the end", |r| r.a.task.finished.is_some()).await;
    assert!(did.len() == 1 && did[0].starts_with("click(96"), "{did:?}");
    // it goes on looking in vain: the third time counts
    let mut r = held("own-gone-thrice", None);
    own(&mut r, Places::Thousandths, vec![on("保存图标", true, 200, 500), no(), on("保存图标", true, 400, 500), no(), on("保存图标", true, 600, 500), no(), done()], says("")).await;
    r.type_in("存一下");
    assert_eq!(r.until("the end", |r| r.a.task.finished.is_some()).await, ["click(1152, 540)"]);
    // what comes before it is done, what comes after it is not
    let mut r = held("own-gone-row", None);
    let asked = own(&mut r, Places::Thousandths, vec![row(500), no(), done()], says("")).await;
    r.type_in("写好存一下");
    assert_eq!(r.until("the end", |r| r.a.task.finished.is_some()).await, ["click(192, 108)"]);
    assert!(looking(&asked)[1].to_string().contains("it came after what could not be done"), "{}", looking(&asked)[1]);
}

/// Every press is checked just before it, with the real hand. Returns what was logged and what the service was asked.
async fn precisely(name: &str, script: Vec<Reply>) -> (Rig, Vec<Value>, Heard) {
    let mut r = held(name, None);
    let asked = own(&mut r, Places::Thousandths, script, says("")).await;
    r.a.cfg.provider.precise = true;
    let old = r.a.vision.clone();
    r.a.vision = Arc::new(Vision { provider: r.a.cfg.provider.clone(), case: Case { twice: true, precise: true, ..old.case }, ..(*old).clone() });
    let closer = r.a.vision.closer(r.a.view.clone(), r.a.ledger.clone(), r.a.log.clone());
    with_a_hand(&mut r, Some(closer));
    r.type_in("按 1 和 2");
    let t0 = Instant::now();
    while r.a.task.finished.is_none() {
        assert!(t0.elapsed() < Duration::from_secs(20), "it never came to an end\n{}\n{}", r.log(), r.written());
        tokio::time::sleep(Duration::from_millis(5)).await;
        while let Ok(e) = r._ev.try_recv() {
            if matches!(e, Ev::Model(..) | Ev::Weighed(_) | Ev::Executed(_)) {
                r.a.on(e);
            }
        }
        r.a.on_tick();
    }
    let events = r.written().lines().filter_map(|l| serde_json::from_str(l).ok()).collect();
    (r, events, asked)
}

fn point(x: i32) -> Reply {
    calls(&[("point", json!({"x": x, "y": 500}))])
}

/// One after the other, and each on the screen as it is then.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn with_precise_clicking_every_press_is_looked_at_first() {
    let row = calls(&[("act", json!({"steps": [{"do": "click", "target": "数字 1", "small": true, "x": 385, "y": 403}, {"do": "click", "target": "数字 2", "small": false, "x": 480, "y": 403}]}))]);
    let script = vec![row, point(500), point(600), clicks(&[(385, 532)]), on("数字 9", false, 800, 900), calls(&[("not_here", json!({}))]), on("数字 9", false, 801, 900), done()];
    let (r, events, asked) = precisely("own-precise", script).await;
    let log = r.written();
    let steps: Vec<_> = events.iter().filter(|e| e["ev"] == "step").map(|e| (e["pressed"].clone(), e["why"].is_null())).collect();
    // a tenth of 480 pixels further on; and the last one is not looked at again, for the model insists on it
    assert_eq!(steps, [(json!([740, 435]), true), (json!([970, 435]), true), (Value::Null, false), (Value::Null, true)], "{log}");
    let kinds: Vec<_> = questions(&asked).iter().map(|q| if q["tools"].as_array().unwrap().len() > 3 { "whole" } else { "part" }).collect();
    assert_eq!(kinds, ["whole", "part", "part", "whole", "whole", "part", "whole", "whole"], "what is called small is not looked at twice");
    let q = looking(&asked);
    assert!(q[1].to_string().contains("it was found a little beside the place you gave"), "{}", q[1]);
    assert!(q[2].to_string().contains("the place is looked at enlarged, and for that its") && q[2].to_string().contains("右上角的关闭小叉"), "{}", q[2]);
    assert!(q[3].to_string().contains("that place does not show what you named"), "{}", q[3]);
    assert_eq!((r.a.task.trouble, r.a.task.unnamed, r.a.task.not_there.len()), (0, 0, 0));
}

/// Who leaves out what it presses is told so every time, but not for ever.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn whoever_names_nothing_is_told_again_after_it_has_learned_it() {
    let nameless = || clicks(&[(385, 532)]);
    let script = vec![nameless(), nameless(), nameless(), on("数字 2", false, 480, 403), point(500), nameless(), on("数字 3", false, 575, 403), point(500), done()];
    let (r, events, _) = precisely("own-nameless", script).await;
    let seen: Vec<_> = events.iter().filter_map(|e| match e["ev"].as_str()? {
        "unnamed" => Some("told"),
        "looked_before_pressing" => Some("looked"),
        "step" => Some("pressed"),
        _ => None,
    }).collect();
    assert_eq!(seen, ["told", "told", "pressed", "looked", "pressed", "told", "looked", "pressed"], "{}", r.written());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn lean_requests_keep_the_tool_result_and_send_only_the_current_screen() {
    let mut r = held("lean-service", None);
    let asked = own(&mut r, Places::Thousandths, vec![clicks(&[(500, 500)]), done()], says("")).await;
    (r.a.cfg.provider.pace, r.a.cfg.provider.twice) = (Pace::Fast, true);
    r.a.cfg.model = toml::from_str("lean = true").unwrap();
    r.type_in("点一下中间");
    assert_eq!(r.whys(), ["speech"]);
    assert!(!r.a.flights.values().any(|f| f.quick));
    assert_eq!(r.until("the end", |r| r.a.task.finished.is_some()).await, ["click(960, 540)"]);
    let q = questions(&asked);
    assert_eq!(q.len(), 2);
    for body in &q {
        let messages = body["messages"].to_string();
        assert_eq!(messages.matches("data:image/jpeg;base64,").count(), 1);
        assert!(!messages.contains("\"once\":"));
        assert!(newest(body).contains("Screen now"));
    }
    assert_eq!(roles(&q[1]), ["system", "user", "assistant", "tool", "user"]);
    let m = &q[1]["messages"];
    assert!(m[1]["content"].to_string().contains("点一下中间"));
    let note = r.a.vision.prompts.note("lean_done", &[]);
    assert!(!note.is_empty() && !newest(&q[0]).contains(&note) && newest(&q[1]).contains(&note));
    assert_eq!(m[2]["tool_calls"][0]["id"], m[3]["tool_call_id"]);
    assert!(m[3]["content"].as_str().unwrap().contains("done"));
}

#[tokio::test]
async fn lean_fast_only_races_a_silent_request_then_backs_off() {
    let mut r = held("lean-silent", None);
    own(&mut r, Places::Thousandths, vec![done()], says("")).await;
    let service = Service::new("http://127.0.0.1:9/v1/chat/completions", Manner::new(Format::Chat), (Places::Pixels, false), false, 1300);
    let v = Arc::make_mut(&mut r.a.vision);
    v.line = v.line.take().map(|l| l.at_service(Some(Arc::new(service))));
    (r.a.cfg.provider.pace, r.a.cfg.provider.twice) = (Pace::Fast, true);
    r.a.cfg.model = toml::from_str("lean = true\nhedge_ms = 1500").unwrap();
    r.type_in("点一下中间");
    let first = r.flight();
    let age = |r: &mut Rig, ms| {
        for f in r.a.flights.values_mut() {
            f.heard_of = Instant::now() - Duration::from_millis(ms);
        }
        r.a.on_tick();
    };
    age(&mut r, 800);
    assert_eq!(r.whys(), ["speech"]);
    age(&mut r, 1800);
    assert_eq!(r.whys(), ["speech", "hedge"]);
    age(&mut r, 5400);
    assert_eq!(r.whys(), ["speech", "hedge"], "further silence uses normal backoff");
    let second = r.flight();
    r.reply(second, Action::Click { x: 10, y: 20 });
    r.reply(first, Action::Click { x: 90, y: 80 });
    assert_eq!(r.presses(), ["click(10, 20)"]);
}

#[tokio::test]
async fn lean_keeps_confirmation_and_does_not_change_openai_dispatch() {
    let mut r = held("lean-openai", None);
    assert!(!r.a.cfg.model.lean);
    r.a.cfg.model.lean = true;
    r.type_in("打开记事本");
    assert!(r.a.flights.values().any(|f| f.quick));

    let mut r = held("lean-confirm", None);
    r.a.cfg.model.lean = true;
    r.a.cfg.provider.api = Api::DeepSeek;
    r.a.cfg.provider.twice = true;
    r.type_in("把这封信发出去");
    assert_eq!(r.whys(), ["speech"]);
    let id = r.flight();
    r.reply(id, Action::AskConfirm { what: "发送邮件".into() });
    assert!(r.a.confirm.is_some() && r.presses().is_empty());
    r.type_in("取消");
    assert!(r.a.confirm.is_none() && r.presses().is_empty());
}

#[tokio::test]
async fn lean_done_rejects_a_late_click_from_the_original_question() {
    let mut r = held("lean-finished", None);
    r.a.cfg.model.lean = true;
    r.a.cfg.provider.api = Api::DeepSeek;
    r.a.cfg.provider.twice = true;
    r.type_in("点一下中间");
    let original = r.flight();
    let old = Instant::now() - Duration::from_secs(8);
    let f = r.a.flights.get_mut(&original).unwrap();
    (f.t0, f.heard_of) = (old, old);
    r.a.on_tick();
    let backup = r.flight();
    assert_ne!(original, backup);
    r.reply(backup, Action::Done);
    assert!(r.a.task.finished.is_some());
    r.reply(original, Action::Click { x: 90, y: 80 });
    r.reply(backup, Action::Click { x: 120, y: 100 });
    assert!(r.presses().is_empty());
    r.end(original);
    r.end(backup);
    assert!(r.a.flights.is_empty());
}
