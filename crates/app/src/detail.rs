//! A title's page: art, what it is, where to go on watching; a series'
//! seasons and episodes.
use crate::{App, Detail, Episode, on_ui, with_app};
use kinopub_core::{Error, Item, Video};
use slint::{Model, ModelRc, VecModel};
use std::rc::Rc;

/// The open title, kept to switch seasons and to play.
#[derive(Default)]
pub struct State {
    generation: u64,
    id: i64,
    item: Option<Item>,
    episodes: Option<Rc<VecModel<Episode>>>,
}

pub fn open(app: &Rc<App>, id: i64) {
    let Some(ui) = app.ui.upgrade() else { return };
    let generation = {
        let mut s = app.detail.borrow_mut();
        s.generation += 1;
        s.id = id;
        s.item = None;
        s.episodes = None;
        s.generation
    };
    ui.set_detail(Detail::default());
    ui.set_detail_loading(true);
    ui.set_detail_error("".into());
    ui.set_seasons(ModelRc::default());
    ui.set_episodes(ModelRc::default());
    ui.set_season(0);
    ui.set_screen(2);
    let (client, weak) = (app.client.clone(), app.ui.clone());
    std::thread::spawn(move || match client.item(id) {
        Ok(item) => on_ui(&weak, move |_| with_app(|app| show(app, generation, item))),
        Err(e) => on_ui(&weak, move |ui| {
            if matches!(e, Error::LoggedOut) {
                with_app(crate::login::start);
                return;
            }
            ui.set_detail_loading(false);
            ui.set_detail_error(format!("Не удалось открыть: {e}").into());
        }),
    });
}

pub fn back(app: &Rc<App>) {
    app.detail.borrow_mut().generation += 1;
    if let Some(ui) = app.ui.upgrade() {
        ui.set_screen(1);
    }
}

pub fn retry(app: &Rc<App>) {
    let id = app.detail.borrow().id;
    open(app, id);
}

fn show(app: &Rc<App>, generation: u64, item: Item) {
    let Some(ui) = app.ui.upgrade() else { return };
    if app.detail.borrow().generation != generation {
        return;
    }
    let next = next_up(&item);
    let (title, original) = split_title(&item.title);
    ui.set_detail(Detail {
        id: item.id as i32,
        title: title.into(),
        original: original.into(),
        info: info(&item).into(),
        plot: item.plot.clone().into(),
        cast: item.cast.clone().into(),
        director: item.director.clone().into(),
        imdb: item.imdb_rating.filter(|r| *r > 0.).map(|r| format!("IMDb {r:.1}")).unwrap_or_default().into(),
        kp: item.kinopoisk_rating.filter(|r| *r > 0.).map(|r| format!("КП {r:.1}")).unwrap_or_default().into(),
        art: Default::default(),
        loaded: false,
        series: item.is_series(),
        play_label: next.as_ref().map(|n| n.label.clone()).unwrap_or_default().into(),
        play_note: next.as_ref().map(|n| n.note.clone()).unwrap_or_default().into(),
    });
    ui.set_detail_loading(false);
    let art = if item.posters.wide.is_empty() { &item.posters.big } else { &item.posters.wide };
    let weak = app.ui.clone();
    app.images.load(art, 1920, move |px| {
        on_ui(&weak, move |ui| {
            with_app(|app| {
                if app.detail.borrow().generation == generation {
                    let mut d = ui.get_detail();
                    d.art = slint::Image::from_rgba8(px);
                    d.loaded = true;
                    ui.set_detail(d);
                }
            })
        })
    });
    // KINOPUB_PLAY: play at once (checks).
    static PLAYED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    let autoplay = std::env::var_os("KINOPUB_PLAY").is_some() && !PLAYED.swap(true, std::sync::atomic::Ordering::Relaxed);
    if item.is_series() {
        let labels: Vec<slint::SharedString> = item
            .seasons
            .iter()
            .map(|s| if s.title.is_empty() || s.title.chars().all(|c| c.is_ascii_digit()) { format!("Сезон {}", s.number) } else { s.title.clone() }.into())
            .collect();
        ui.set_seasons(ModelRc::from(Rc::new(VecModel::from(labels))));
        // Open on the season of the episode to watch next.
        let start = next
            .and_then(|n| n.season)
            .and_then(|s| item.seasons.iter().position(|x| x.number == s))
            .unwrap_or(0);
        app.detail.borrow_mut().item = Some(item);
        pick_season(app, start as i32);
    } else {
        app.detail.borrow_mut().item = Some(item);
    }
    if autoplay
        && let (Some((_, season, number, resume)), Some(item)) = (play_target(app), self::item(app))
    {
        crate::player::play(app, &item, season, number, resume);
    }
}

pub fn pick_season(app: &Rc<App>, index: i32) {
    let Some(ui) = app.ui.upgrade() else { return };
    let (generation, season) = {
        let s = app.detail.borrow();
        let Some(season) = s.item.as_ref().and_then(|i| i.seasons.get(index.max(0) as usize)).cloned() else { return };
        (s.generation, season)
    };
    ui.set_season(index);
    let model = Rc::new(VecModel::from(
        season
            .episodes
            .iter()
            .map(|e| Episode {
                season: season.number,
                number: e.number,
                title: if e.title.trim().is_empty() { format!("Серия {}", e.number) } else { e.title.clone() }.into(),
                info: episode_info(e).into(),
                thumb: Default::default(),
                loaded: false,
                progress: progress(e),
                watched: watched(e),
            })
            .collect::<Vec<_>>(),
    ));
    ui.set_episodes(ModelRc::from(model.clone()));
    app.detail.borrow_mut().episodes = Some(model);
    for (i, e) in season.episodes.iter().enumerate() {
        let weak = app.ui.clone();
        app.images.load(&e.thumbnail, 576, move |px| {
            on_ui(&weak, move |_| {
                with_app(|app| {
                    let s = app.detail.borrow();
                    if s.generation != generation {
                        return;
                    }
                    if let Some(m) = &s.episodes
                        && let Some(mut row) = m.row_data(i)
                        && row.season == season.number
                    {
                        row.thumb = slint::Image::from_rgba8(px);
                        row.loaded = true;
                        m.set_row_data(i, row);
                    }
                })
            })
        });
    }
}

/// The open title.
pub fn item(app: &Rc<App>) -> Option<Item> {
    app.detail.borrow().item.clone()
}

/// Where an episode stopped, s (0: from the start).
pub fn resume_of(item: &Item, season: i32, number: i32) -> i64 {
    item.seasons
        .iter()
        .find(|s| s.number == season)
        .and_then(|s| s.episodes.iter().find(|e| e.number == number))
        .filter(|e| started(e))
        .map_or(0, |e| e.watching.time)
}

/// What «play» starts: (season for a series, video number, where to resume, s).
pub fn play_target(app: &Rc<App>) -> Option<(i64, Option<i32>, i32, i64)> {
    let s = app.detail.borrow();
    let item = s.item.as_ref()?;
    let n = next_up(item)?;
    Some((item.id, n.season, n.number, n.resume))
}

/// What to watch next and how the button says it.
#[derive(Debug, PartialEq)]
struct Next {
    season: Option<i32>,
    number: i32,
    /// Seconds to start from.
    resume: i64,
    label: String,
    note: String,
}

fn watched(v: &Video) -> bool {
    v.watched == 1 || v.watching.status == 1
}

/// Started and not finished.
fn started(v: &Video) -> bool {
    !watched(v) && v.watching.time > 0
}

fn progress(v: &Video) -> f32 {
    if started(v) && v.duration > 0 { (v.watching.time as f32 / v.duration as f32).clamp(0.02, 1.) } else { 0. }
}

fn left(v: &Video) -> String {
    let min = ((v.duration - v.watching.time).max(0) + 59) / 60;
    format!("осталось {min} мин")
}

fn next_up(item: &Item) -> Option<Next> {
    if !item.is_series() {
        let v = item.videos.first()?;
        return Some(if started(v) {
            Next { season: None, number: v.number.max(1), resume: v.watching.time, label: "Продолжить".into(), note: left(v) }
        } else {
            Next {
                season: None,
                number: v.number.max(1),
                resume: 0,
                label: if watched(v) { "Смотреть снова" } else { "Смотреть" }.into(),
                note: String::new(),
            }
        });
    }
    let all: Vec<(i32, &Video)> = item.seasons.iter().flat_map(|s| s.episodes.iter().map(move |e| (s.number, e))).collect();
    let (first_s, first) = *all.first()?;
    let tag = |s: i32, e: &Video| format!("С{s} Э{}", e.number);
    // Where the viewer stopped: the last started episode; else the one
    // after the last watched; all watched: from the start.
    if let Some((s, e)) = all.iter().rev().find(|(_, e)| started(e)) {
        return Some(Next { season: Some(*s), number: e.number, resume: e.watching.time, label: format!("Продолжить · {}", tag(*s, e)), note: left(e) });
    }
    match all.iter().rposition(|(_, e)| watched(e)) {
        None => Some(Next { season: Some(first_s), number: first.number, resume: 0, label: format!("Смотреть · {}", tag(first_s, first)), note: String::new() }),
        Some(i) if i + 1 < all.len() => {
            let (s, e) = all[i + 1];
            Some(Next { season: Some(s), number: e.number, resume: 0, label: format!("Смотреть · {}", tag(s, e)), note: "следующая серия".into() })
        }
        Some(_) => Some(Next { season: Some(first_s), number: first.number, resume: 0, label: "Смотреть снова".into(), note: String::new() }),
    }
}

fn episode_info(e: &Video) -> String {
    let mut s = if e.duration > 0 { format!("{} мин", (e.duration + 30) / 60) } else { String::new() };
    if started(e) {
        s = format!("{s} · {}", left(e));
    }
    s
}

/// «2014 · Фантастика, Драма · США · 2 ч 49 мин».
fn info(i: &Item) -> String {
    let mut parts: Vec<String> = vec![];
    if i.year > 0 {
        parts.push(i.year.to_string());
    }
    let genres: Vec<_> = i.genres.iter().take(3).map(|g| g.title.as_str()).collect();
    if !genres.is_empty() {
        parts.push(genres.join(", "));
    }
    if let Some(c) = i.countries.first() {
        parts.push(c.title.clone());
    }
    if i.is_series() {
        let n = i.seasons.len();
        if n > 0 {
            parts.push(format!("{n} {}", plural(n, "сезон", "сезона", "сезонов")));
        }
    } else {
        let secs = if i.duration.average > 0 { i.duration.average } else { i.videos.first().map_or(0, |v| v.duration) };
        if secs > 0 {
            let (h, m) = (secs / 3600, (secs % 3600 + 30) / 60);
            parts.push(if h > 0 { format!("{h} ч {m} мин") } else { format!("{m} мин") });
        }
    }
    parts.join(" · ")
}

fn plural<'a>(n: usize, one: &'a str, few: &'a str, many: &'a str) -> &'a str {
    match (n % 10, n % 100) {
        (1, 11) => many,
        (1, _) => one,
        (2..=4, 12..=14) => many,
        (2..=4, _) => few,
        _ => many,
    }
}

/// «Дом дракона / House of the Dragon» → («Дом дракона», «House of the Dragon»).
fn split_title(t: &str) -> (String, String) {
    match t.split_once(" / ") {
        Some((a, b)) => (a.trim().to_string(), b.trim().to_string()),
        None => (t.trim().to_string(), String::new()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kinopub_core::{Season, Watching};

    fn ep(number: i32, watched: i32, time: i64) -> Video {
        Video { number, watched, duration: 3000, watching: Watching { status: if watched == 1 { 1 } else { 0 }, time }, ..Default::default() }
    }

    fn series(eps: Vec<Vec<Video>>) -> Item {
        Item {
            kind: "serial".into(),
            seasons: eps.into_iter().enumerate().map(|(i, e)| Season { number: i as i32 + 1, episodes: e, ..Default::default() }).collect(),
            ..Default::default()
        }
    }

    #[test]
    fn series_go_on_where_left() {
        let fresh = series(vec![vec![ep(1, -1, 0), ep(2, -1, 0)]]);
        assert_eq!(next_up(&fresh).unwrap().label, "Смотреть · С1 Э1");
        let mid = series(vec![vec![ep(1, 1, 0), ep(2, -1, 0)], vec![ep(1, -1, 0)]]);
        let n = next_up(&mid).unwrap();
        assert_eq!((n.season, n.number, n.resume), (Some(1), 2, 0));
        let started = series(vec![vec![ep(1, 1, 0), ep(2, 0, 1200)]]);
        let n = next_up(&started).unwrap();
        assert_eq!((n.number, n.resume, n.note.as_str()), (2, 1200, "осталось 30 мин"));
        let across = series(vec![vec![ep(1, 1, 0)], vec![ep(1, -1, 0)]]);
        assert_eq!(next_up(&across).unwrap().season, Some(2));
        let done = series(vec![vec![ep(1, 1, 0)]]);
        assert_eq!(next_up(&done).unwrap().label, "Смотреть снова");
    }

    #[test]
    fn movies_resume() {
        let m = Item { kind: "movie".into(), videos: vec![ep(1, 0, 600)], ..Default::default() };
        assert_eq!(next_up(&m).unwrap().label, "Продолжить");
        assert_eq!(next_up(&m).unwrap().resume, 600);
    }

    #[test]
    fn russian_plurals() {
        assert_eq!(plural(1, "сезон", "сезона", "сезонов"), "сезон");
        assert_eq!(plural(3, "сезон", "сезона", "сезонов"), "сезона");
        assert_eq!(plural(11, "сезон", "сезона", "сезонов"), "сезонов");
        assert_eq!(plural(22, "сезон", "сезона", "сезонов"), "сезона");
    }
}
