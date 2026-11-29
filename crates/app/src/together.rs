//! «Вместе»: rooms on the household server to watch together.
//!
//! One event stream (`/live`) brings the rooms' list, the open room (who is
//! in, the suggestions, the playback) and the others' pointers. The
//! playback is shared: anyone's pause, seek or next episode goes to the
//! server and comes back to everyone as the room's state, which each app
//! applies to its own player (its own stream link, voice and quality). An
//! action is applied here at once too: the state coming back then matches
//! and changes nothing. Off by more than 1.5 s: a seek. While someone loads
//! or buffers, the room waits for them.
use crate::{App, Card, Member, Pointer, RoomPick, RoomRow, Together, on_ui, with_app};
use kinopub_core::Client;
use serde_json::{Value, json};
use slint::{ComponentHandle, Model, ModelRc, VecModel};
use std::{
    cell::RefCell,
    io::BufRead,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

/// The tab's place in the bar.
pub const TAB: usize = 6;

/// This app's stream on the server (0: none yet).
static CONN: AtomicU64 = AtomicU64::new(0);
/// Bumped on every new stream: an older one's thread ends.
static GEN: AtomicU64 = AtomicU64::new(0);

#[derive(Default)]
struct State {
    /// The server's clock minus this one's, ms.
    offset: i64,
    /// The room this app is in (0: none), and its suggestions in order.
    room: i64,
    items: Vec<(i64, i64)>,
    voted: Vec<bool>,
    /// The room's playback as last heard.
    play: Option<Value>,
    /// This app watches the room's playback.
    watching: bool,
    /// The room's media being opened here (item, season, episode).
    loading: Option<(i64, i64, i64)>,
    /// Buffering since (to tell the room after 2 s), and told.
    buffering: Option<Instant>,
    told: bool,
    /// The others' pointers: conn → (name, colour, x, y, when).
    pointers: Vec<(u64, String, String, f32, f32, Instant)>,
    sent_pointer: (f32, f32),
    /// An invitation turned down (its playback's rev).
    dismissed: u64,
    /// The suggestions' cards (art fills in as it comes).
    cards: Option<Rc<VecModel<Card>>>,
    generation: u64,
    note_until: Option<Instant>,
}

thread_local! {
    static ST: RefCell<State> = RefCell::new(State::default());
    /// Ten times a second while in a room: the pointer over its page.
    static POINTER: slint::Timer = slint::Timer::default();
}

fn local_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64)
}

fn server_ms() -> i64 {
    local_ms() + ST.with(|s| s.borrow().offset)
}

fn my_name(app: &Rc<App>) -> String {
    app.client.via().map(|v| v.nick).unwrap_or_default()
}

/// The stream (anew: started, or the server or the name changed).
pub fn start(app: &Rc<App>) {
    let on = app.client.via().is_some();
    if let Some(ui) = app.ui.upgrade() {
        ui.global::<Together>().set_on(on);
        if !on && ui.get_tab() == TAB as i32 {
            crate::home::pick_tab(app, crate::home::HOME);
        }
    }
    let generation = GEN.fetch_add(1, Ordering::Relaxed) + 1;
    CONN.store(0, Ordering::Relaxed);
    if !on {
        return;
    }
    let (client, weak) = (app.client.clone(), app.ui.clone());
    std::thread::spawn(move || stream(&client, generation, &weak));
}

fn stream(client: &Arc<Client>, generation: u64, weak: &slint::Weak<crate::AppWindow>) {
    let mut tries = 0usize;
    loop {
        if GEN.load(Ordering::Relaxed) != generation || client.via().is_none() {
            return;
        }
        if let Ok(reader) = client.live() {
            tries = 0;
            for line in reader.lines() {
                if GEN.load(Ordering::Relaxed) != generation {
                    return;
                }
                let Ok(line) = line else { break };
                if let Some(data) = line.strip_prefix("data: ")
                    && let Ok(v) = serde_json::from_str::<Value>(data)
                {
                    on_ui(weak, move |_| with_app(|app| event(app, v)));
                }
            }
        }
        CONN.store(0, Ordering::Relaxed);
        std::thread::sleep(Duration::from_secs([1, 2, 5, 10][tries.min(3)]));
        tries += 1;
    }
}

/// A command for the server, in the background; `then` gets its answer.
fn post(app: &Rc<App>, path: &'static str, body: Value, then: Option<Box<dyn FnOnce(&Rc<App>, Value) + Send>>) {
    let (client, weak) = (app.client.clone(), app.ui.clone());
    crate::bg::run(move || {
        let conn = CONN.load(Ordering::Relaxed);
        if let Ok(answer) = client.room(path, &body, conn)
            && let Some(then) = then
        {
            on_ui(&weak, move |_| with_app(|app| then(app, answer)));
        }
    });
}

fn play_cmd(app: &Rc<App>, mut body: Value) {
    let room = ST.with(|s| s.borrow().room);
    if room == 0 {
        return;
    }
    body["room"] = json!(room);
    post(app, "rooms/play", body, None);
}

fn color(hex: &str) -> slint::Color {
    let v = u32::from_str_radix(hex.trim_start_matches('#'), 16).unwrap_or(0x888888);
    slint::Color::from_rgb_u8((v >> 16) as u8, (v >> 8) as u8, v as u8)
}

fn title_of(app: &Rc<App>, id: i64) -> String {
    app.library.detail(id).or_else(|| app.library.item(id)).map(|i| crate::home::local_title(&i.title).to_string()).unwrap_or_else(|| "…".into())
}

/// «Чернобыль · С1 Э2».
fn media_line(app: &Rc<App>, p: &Value) -> String {
    let title = title_of(app, p["item"].as_i64().unwrap_or(0));
    match p["season"].as_i64().unwrap_or(0) {
        0 => title,
        s => format!("{title} · С{s} Э{}", p["episode"].as_i64().unwrap_or(1)),
    }
}

fn event(app: &Rc<App>, v: Value) {
    let Some(ui) = app.ui.upgrade() else { return };
    let g = ui.global::<Together>();
    match v["type"].as_str().unwrap_or("") {
        "hello" => {
            CONN.store(v["conn"].as_u64().unwrap_or(0), Ordering::Relaxed);
            let room = ST.with(|s| {
                let mut s = s.borrow_mut();
                s.offset = v["now"].as_i64().unwrap_or(0) - local_ms();
                s.room
            });
            // Back after a break: into the same room again.
            if room != 0 {
                post(app, "rooms/join", json!({ "room": room }), None);
            } else if let Some(id) = std::env::var("KINOPUB_ROOM").ok().and_then(|v| v.parse().ok()) {
                // KINOPUB_ROOM=<id>: into that room at start (checks).
                crate::home::pick_tab(app, TAB);
                enter(app, id);
            }
        }
        "rooms" => {
            let rows: Vec<RoomRow> = v["rooms"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|r| RoomRow {
                    id: r["id"].as_i64().unwrap_or(0) as i32,
                    title: r["title"].as_str().unwrap_or("").into(),
                    online: r["online"].as_array().into_iter().flatten().filter_map(|m| m["name"].as_str()).collect::<Vec<_>>().join(", ").into(),
                    playing: if r["playing"].is_object() { format!("Идёт: {}", media_line(app, &r["playing"])).into() } else { "".into() },
                    items: r["items"].as_i64().unwrap_or(0) as i32,
                })
                .collect();
            g.set_rooms(ModelRc::from(Rc::new(VecModel::from(rows))));
        }
        "room" => {
            let id = v["id"].as_i64().unwrap_or(0);
            if id != ST.with(|s| s.borrow().room) {
                return;
            }
            g.set_room_title(v["title"].as_str().unwrap_or("").into());
            let members: Vec<Member> = v["online"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|m| {
                    let name = m["name"].as_str().unwrap_or("?");
                    Member { name: name.into(), initial: name.chars().next().map(|c| c.to_uppercase().to_string()).unwrap_or_default().into(), color: color(m["color"].as_str().unwrap_or("")) }
                })
                .collect();
            g.set_members(ModelRc::from(Rc::new(VecModel::from(members))));
            show_items(app, &v["items"]);
            on_play(app, &v["play"]);
        }
        "play" => {
            if v["room"].as_i64() == Some(ST.with(|s| s.borrow().room)) {
                on_play(app, &v["play"]);
            }
        }
        "cursor" => {
            let conn = v["conn"].as_u64().unwrap_or(0);
            ST.with(|s| {
                let mut s = s.borrow_mut();
                s.pointers.retain(|p| p.0 != conn);
                s.pointers.push((
                    conn,
                    v["name"].as_str().unwrap_or("").to_string(),
                    v["color"].as_str().unwrap_or("").to_string(),
                    v["x"].as_f64().unwrap_or(0.) as f32,
                    v["y"].as_f64().unwrap_or(0.) as f32,
                    Instant::now(),
                ));
            });
            show_pointers(app);
        }
        _ => {}
    }
}

fn show_items(app: &Rc<App>, items: &Value) {
    let Some(ui) = app.ui.upgrade() else { return };
    let me = my_name(app);
    let mut picks = Vec::new();
    let mut info = Vec::new();
    let mut ids = Vec::new();
    let mut voted = Vec::new();
    for it in items.as_array().into_iter().flatten() {
        let Some(id) = it["item"].as_i64() else { continue };
        let Some(item) = app.library.detail(id).or_else(|| app.library.item(id)) else { continue };
        let votes: Vec<&str> = it["votes"].as_array().into_iter().flatten().filter_map(|v| v.as_str()).collect();
        let mine = votes.iter().any(|v| v.eq_ignore_ascii_case(&me));
        let mut c = crate::home::card(&item, false);
        c.subtitle = format!("Предложил(а) {}", it["added_by"].as_str().unwrap_or(""));
        picks.push(c);
        info.push(RoomPick { votes: votes.len() as i32, voted: mine, by: it["added_by"].as_str().unwrap_or("").into() });
        ids.push((id, it["season"].as_i64().unwrap_or(0)));
        voted.push(mine);
    }
    let same = ST.with(|s| s.borrow().items == ids);
    if !same {
        let model = Rc::new(VecModel::<Card>::default());
        let generation = ST.with(|s| {
            let mut s = s.borrow_mut();
            s.generation += 1;
            s.cards = Some(model.clone());
            s.generation
        });
        crate::home::fill(app, &model, picks, false, crate::home::Target::Room { generation });
        ui.global::<Together>().set_picks(ModelRc::from(model));
    }
    ST.with(|s| {
        let mut s = s.borrow_mut();
        s.items = ids;
        s.voted = voted;
    });
    ui.global::<Together>().set_pick_info(ModelRc::from(Rc::new(VecModel::from(info))));
}

/// The suggestions' cards (for their art), if still shown.
pub fn cards(_app: &Rc<App>, generation: u64) -> Option<Rc<VecModel<Card>>> {
    ST.with(|s| {
        let s = s.borrow();
        (s.generation == generation).then(|| s.cards.clone()).flatten()
    })
}

fn show_pointers(app: &Rc<App>) {
    let Some(ui) = app.ui.upgrade() else { return };
    let list: Vec<Pointer> = ST.with(|s| {
        let mut s = s.borrow_mut();
        s.pointers.retain(|p| p.5.elapsed() < Duration::from_secs(8));
        s.pointers.iter().map(|p| Pointer { name: p.1.as_str().into(), color: color(&p.2), x: p.3, y: p.4 }).collect()
    });
    let g = ui.global::<Together>();
    let model = g.get_pointers();
    // The same people: moved in place (their arrows glide).
    if model.row_count() == list.len()
        && let Some(vm) = model.as_any().downcast_ref::<VecModel<Pointer>>()
    {
        for (i, p) in list.into_iter().enumerate() {
            vm.set_row_data(i, p);
        }
        return;
    }
    g.set_pointers(ModelRc::from(Rc::new(VecModel::from(list))));
}

/// The room's playback heard.
fn on_play(app: &Rc<App>, play: &Value) {
    let Some(ui) = app.ui.upgrade() else { return };
    let g = ui.global::<Together>();
    let me = my_name(app);
    let (watching, dismissed) = ST.with(|s| {
        let mut s = s.borrow_mut();
        s.play = play.is_object().then(|| play.clone());
        if s.play.is_none() {
            s.watching = false;
            s.loading = None;
        }
        (s.watching, s.dismissed)
    });
    if !play.is_object() {
        g.set_play_line("".into());
        g.set_can_join(false);
        g.set_invite("".into());
        return;
    }
    let by = play["by"].as_str().unwrap_or("");
    let waiting: Vec<&str> = play["waiting"].as_array().into_iter().flatten().filter_map(|w| w.as_str()).collect();
    let state = if !waiting.is_empty() {
        format!(" · ждём: {}", waiting.join(", "))
    } else if play["paused"].as_bool() == Some(true) {
        " · пауза".into()
    } else {
        String::new()
    };
    g.set_play_line(format!("Идёт: {}{state}", media_line(app, play)).into());
    g.set_can_join(!watching);
    let rev = play["rev"].as_u64().unwrap_or(0);
    let others = !by.eq_ignore_ascii_case(&me);
    if !watching && others && play["action"] == "start" && rev != dismissed {
        // KINOPUB_ROOM_JOIN: joined at once (checks).
        if std::env::var_os("KINOPUB_ROOM_JOIN").is_some() {
            join_playback(app);
            return;
        }
        g.set_invite(format!("{by} запускает «{}»", media_line(app, play)).into());
    }
    if watching {
        let action = play["action"].as_str().unwrap_or("");
        let note = match action {
            _ if !waiting.is_empty() => format!("Ждём: {}…", waiting.join(", ")),
            "pause" if others => format!("{by} поставил(а) паузу"),
            "resume" if others => format!("{by} продолжил(а)"),
            "seek" if others => format!("{by} перемотал(а)"),
            "episode" | "ended" if others => format!("{by}: следующая серия"),
            _ => String::new(),
        };
        if !note.is_empty() {
            g.set_note(note.into());
            ST.with(|s| s.borrow_mut().note_until = Some(Instant::now() + Duration::from_secs(3)));
        } else if waiting.is_empty() && g.get_note().starts_with("Ждём") {
            g.set_note("".into());
        }
        apply(app);
    }
}

/// The room's playback onto this player.
fn apply(app: &Rc<App>) {
    let Some(ui) = app.ui.upgrade() else { return };
    let Some(p) = ST.with(|s| s.borrow().play.clone()) else { return };
    let media = (p["item"].as_i64().unwrap_or(0), p["season"].as_i64().unwrap_or(0), p["episode"].as_i64().unwrap_or(1));
    let paused = p["paused"].as_bool().unwrap_or(true);
    let expected = p["position"].as_f64().unwrap_or(0.) + if paused { 0. } else { (server_ms() - p["at"].as_i64().unwrap_or(0)).max(0) as f64 / 1000. };
    if crate::player::loaded(app) != Some(media) {
        let opening = ST.with(|s| s.borrow().loading == Some(media));
        if !opening {
            ST.with(|s| s.borrow_mut().loading = Some(media));
            play_cmd(app, json!({ "action": "buffering" }));
            crate::detail::play_at(app, media.0, media.1, media.2, expected as i64);
        }
        return;
    }
    if ST.with(|s| s.borrow().loading.is_some()) {
        return;
    }
    let here = ui.get_player_time() as f64;
    let drift = here - expected;
    // Far off: a seek; a little: a slightly faster or slower pace until
    // the next look (3 s), unnoticed; close: the normal pace.
    let speed = if paused || drift.abs() < 0.25 || drift.abs() > 1.5 { 1.0 } else if drift > 0. { 0.95 } else { 1.05 };
    eprintln!("together: room {expected:.1} s{}, here {here:.1} s, speed {speed}", if paused { " paused" } else { "" });
    if drift.abs() > 1.5 {
        crate::player::seek_exact(expected);
    }
    crate::player::set_speed(speed);
    crate::player::set_paused(paused);
}

// ---------------- the player's side ----------------

/// This app watches the room's playback.
pub fn watching() -> bool {
    ST.with(|s| s.borrow().watching)
}

/// In a room: what is played on a title's page starts for everyone.
pub fn in_room() -> bool {
    ST.with(|s| s.borrow().room != 0)
}

/// Played from a title's page while in a room: the room's playback.
pub fn start_here(app: &Rc<App>, item: i64, season: Option<i32>, number: i32, resume: i64) {
    let media = (item, season.unwrap_or(0) as i64, number as i64);
    ST.with(|s| {
        let mut s = s.borrow_mut();
        s.watching = true;
        s.loading = Some(media);
    });
    play_cmd(app, json!({ "action": "start", "item": item, "season": media.1, "episode": media.2, "position": resume }));
}

/// The first frame of what the room plays (or a seek done): ready.
pub fn restarted(app: &Rc<App>) {
    let was_loading = ST.with(|s| s.borrow_mut().loading.take().is_some());
    if was_loading && watching() {
        play_cmd(app, json!({ "action": "ready" }));
        apply(app);
    }
}

/// The player waits for the network (`paused-for-cache`).
pub fn buffering(app: &Rc<App>, on: bool) {
    if !watching() {
        return;
    }
    let told = ST.with(|s| {
        let mut s = s.borrow_mut();
        if on {
            s.buffering.get_or_insert_with(Instant::now);
            false
        } else {
            s.buffering = None;
            std::mem::take(&mut s.told)
        }
    });
    if told {
        play_cmd(app, json!({ "action": "ready" }));
    }
}

/// The viewer paused or went on: everyone does.
pub fn paused_here(app: &Rc<App>, paused: bool, at: f64) {
    if watching() {
        play_cmd(app, json!({ "action": if paused { "pause" } else { "resume" }, "position": at }));
    }
}

/// The viewer moved: everyone does.
pub fn seeked_here(app: &Rc<App>, to: f64) {
    if watching() {
        play_cmd(app, json!({ "action": "seek", "position": to.max(0.) }));
    }
}

/// Another episode for everyone (the room loads it): true if so.
pub fn episode_here(app: &Rc<App>, season: Option<i32>, number: i32) -> bool {
    if !watching() {
        return false;
    }
    play_cmd(app, json!({ "action": "episode", "season": season.unwrap_or(0), "episode": number }));
    true
}

/// The end reached: the first one to get there moves the room on.
pub fn ended_here(app: &Rc<App>, season: Option<i32>, number: i32, next: Option<(i32, i32)>) -> bool {
    if !watching() {
        return false;
    }
    let next = next.map(|(s, e)| json!({ "season": s, "episode": e }));
    play_cmd(app, json!({ "action": "ended", "season": season.unwrap_or(0), "episode": number, "next": next }));
    true
}

/// The player closed here: out of the room's playback (the others go on).
pub fn left_player(app: &Rc<App>) {
    if ST.with(|s| std::mem::take(&mut s.borrow_mut().watching)) {
        ST.with(|s| s.borrow_mut().loading = None);
        play_cmd(app, json!({ "action": "leave" }));
        crate::player::set_speed(1.0);
        if let Some(ui) = app.ui.upgrade() {
            ui.global::<Together>().set_note("".into());
        }
    }
}

fn join_playback(app: &Rc<App>) {
    ST.with(|s| s.borrow_mut().watching = true);
    if let Some(ui) = app.ui.upgrade() {
        let g = ui.global::<Together>();
        g.set_invite("".into());
        g.set_can_join(false);
    }
    apply(app);
}

// ---------------- the page ----------------

fn enter(app: &Rc<App>, room: i64) {
    ST.with(|s| {
        let mut s = s.borrow_mut();
        s.room = room;
        s.items.clear();
        s.pointers.clear();
    });
    POINTER.with(|t| {
        if room == 0 {
            t.stop();
        } else if !t.running() {
            let a = app.clone();
            t.start(slint::TimerMode::Repeated, Duration::from_millis(100), move || send_pointer(&a));
        }
    });
    if let Some(ui) = app.ui.upgrade() {
        let g = ui.global::<Together>();
        g.set_room(room as i32);
        g.set_suggest_label(if room != 0 { "В комнату".into() } else { "".into() });
        if room == 0 {
            g.set_picks(ModelRc::default());
            g.set_members(ModelRc::default());
            g.set_pointers(ModelRc::default());
            g.set_play_line("".into());
        }
    }
    post(app, "rooms/join", json!({ "room": if room != 0 { json!(room) } else { Value::Null } }), None);
}

fn leave(app: &Rc<App>) {
    left_player(app);
    enter(app, 0);
}

/// The pointer over the room's page, ten times a second while it shows.
fn send_pointer(app: &Rc<App>) {
    let Some(ui) = app.ui.upgrade() else { return };
    let shown = ST.with(|s| s.borrow().room != 0) && ui.get_screen() == 1 && ui.get_tab() == TAB as i32 && !crate::tray::hidden();
    if !shown {
        return;
    }
    let Some((x, y)) = crate::chrome::pointer_share() else { return };
    let moved = ST.with(|s| {
        let mut s = s.borrow_mut();
        let (px, py) = s.sent_pointer;
        let moved = (px - x).abs() > 0.002 || (py - y).abs() > 0.002;
        if moved {
            s.sent_pointer = (x, y);
        }
        moved
    });
    if moved {
        post(app, "rooms/cursor", json!({ "x": x, "y": y }), None);
    }
}

/// Every second: a buffering one told after 2 s, the drift mended, notes
/// and old pointers gone.
fn upkeep(app: &Rc<App>) {
    let tell = ST.with(|s| {
        let mut s = s.borrow_mut();
        if !s.told && s.buffering.is_some_and(|t| t.elapsed() > Duration::from_secs(2)) {
            s.told = true;
            return true;
        }
        false
    });
    if tell {
        play_cmd(app, json!({ "action": "buffering" }));
    }
    let note_done = ST.with(|s| {
        let mut s = s.borrow_mut();
        let done = s.note_until.is_some_and(|t| Instant::now() > t);
        if done {
            s.note_until = None;
        }
        done
    });
    if note_done
        && let Some(ui) = app.ui.upgrade()
        && !ui.global::<Together>().get_note().starts_with("Ждём")
    {
        ui.global::<Together>().set_note("".into());
    }
    if ST.with(|s| s.borrow().pointers.iter().any(|p| p.5.elapsed() > Duration::from_secs(8))) {
        show_pointers(app);
    }
    // Every 3 s: the drift.
    static TICK: AtomicU64 = AtomicU64::new(0);
    if TICK.fetch_add(1, Ordering::Relaxed).is_multiple_of(3) && watching() {
        let playing = ST.with(|s| s.borrow().play.as_ref().is_some_and(|p| p["paused"] == false));
        if playing {
            apply(app);
        }
    }
}

pub fn wire(ui: &crate::AppWindow, app: &Rc<App>) {
    let g = ui.global::<Together>();
    let a = app.clone();
    g.on_create(move |title| {
        let title = title.to_string();
        if let Some(ui) = a.ui.upgrade() {
            ui.global::<Together>().set_new_title("".into());
        }
        post(&a, "rooms/create", json!({ "title": title }), Some(Box::new(|app, answer| {
            if let Some(id) = answer["id"].as_i64() {
                enter(app, id);
            }
        })));
    });
    let a = app.clone();
    g.on_open_room(move |id| enter(&a, i64::from(id)));
    let a = app.clone();
    g.on_leave(move || leave(&a));
    let a = app.clone();
    g.on_close_room(move || {
        let room = ST.with(|s| s.borrow().room);
        leave(&a);
        post(&a, "rooms/close", json!({ "room": room }), None);
    });
    let a = app.clone();
    g.on_vote(move |i| {
        let (room, pick) = ST.with(|s| {
            let s = s.borrow();
            (s.room, s.items.get(i as usize).copied().zip(s.voted.get(i as usize).copied()))
        });
        if let Some(((item, _), voted)) = pick {
            post(&a, "rooms/items", json!({ "room": room, "op": if voted { "unvote" } else { "vote" }, "item": item }), None);
        }
    });
    let a = app.clone();
    g.on_remove(move |i| {
        let (room, item) = ST.with(|s| (s.borrow().room, s.borrow().items.get(i as usize).map(|p| p.0)));
        if let Some(item) = item {
            post(&a, "rooms/items", json!({ "room": room, "op": "remove", "item": item }), None);
        }
    });
    let a = app.clone();
    g.on_watch(move |i| {
        if let Some((item, _)) = ST.with(|s| s.borrow().items.get(i as usize).copied()) {
            crate::detail::open(&a, item);
        }
    });
    let a = app.clone();
    g.on_join(move || join_playback(&a));
    let a = app.clone();
    g.on_accept_invite(move || {
        join_playback(&a);
    });
    let a = app.clone();
    g.on_dismiss_invite(move || {
        let rev = ST.with(|s| s.borrow().play.as_ref().and_then(|p| p["rev"].as_u64()).unwrap_or(0));
        ST.with(|s| s.borrow_mut().dismissed = rev);
        if let Some(ui) = a.ui.upgrade() {
            ui.global::<Together>().set_invite("".into());
        }
    });
    let a = app.clone();
    g.on_add(move || crate::home::pick_tab(&a, crate::home::SEARCH));
    let a = app.clone();
    g.on_suggest(move || {
        let room = ST.with(|s| s.borrow().room);
        if let Some(item) = crate::detail::item(&a) {
            post(&a, "rooms/items", json!({ "room": room, "op": "add", "item": item.id }), None);
            if let Some(ui) = a.ui.upgrade() {
                ui.set_detail_error(format!("«{}» — в комнате", crate::home::local_title(&item.title)).into());
            }
        }
    });
    // For the life of the app (notes end outside a room too).
    let second = Box::leak(Box::new(slint::Timer::default()));
    let a = app.clone();
    second.start(slint::TimerMode::Repeated, Duration::from_secs(1), move || upkeep(&a));
}
