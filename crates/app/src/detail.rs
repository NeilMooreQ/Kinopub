//! A title's page: art, what it is, where to go on watching; a series'
//! seasons and episodes. It shows the kept answer at once, then the fresh
//! one; play waits for the fresh one (kept stream links expire).
use crate::{App, Detail, Episode, Fact, on_ui, with_app};
use kinopub_core::{Error, Item, Video};
use slint::{Model, ModelRc, VecModel};
use std::rc::Rc;

/// The open title, kept to switch seasons and to play.
#[derive(Default)]
pub struct State {
    generation: u64,
    id: i64,
    item: Option<Item>,
    /// The item came from the network (not only from what was kept).
    fresh: bool,
    episodes: Option<Rc<VecModel<Episode>>>,
    similar: Option<Rc<VecModel<crate::Card>>>,
    /// Play asked for before the fresh item came.
    want: Option<Want>,
    /// The viewer picked a season (a refresh keeps it).
    season_picked: bool,
    /// The open databases' and TMDB's extras of the title, once here.
    extras: Option<crate::extras::Extras>,
    /// The episodes' downloads looked at again while some go on.
    downloads: slint::Timer,
}

/// What a play button asked for.
#[derive(Clone, Copy)]
pub enum Want {
    /// Where the viewer goes on («Продолжить», «Смотреть»).
    Next,
    Episode(i32, i32),
    /// A room's playback: season (0: a film), episode, at s.
    At(i64, i64, i64),
}

pub fn open(app: &Rc<App>, id: i64) {
    let _t = kinopub_core::trace::span("detail::open");
    let Some(ui) = app.ui.upgrade() else { return };
    crate::player::stop_trailer(app);
    let generation = {
        let mut s = app.detail.borrow_mut();
        s.generation += 1;
        s.id = id;
        s.item = None;
        s.fresh = false;
        s.want = None;
        s.episodes = None;
        s.season_picked = false;
        s.extras = None;
        s.generation
    };
    crate::nav::visit(app, crate::nav::Place::Title(id));
    ui.set_detail(Detail::default());
    ui.set_detail_loading(true);
    ui.set_detail_error("".into());
    ui.set_seasons(ModelRc::default());
    ui.set_episodes(ModelRc::default());
    ui.set_season(0);
    // A new page starts at its top, coming in.
    ui.set_detail_scroll(0.);
    ui.set_detail_leaving(false);
    ui.set_detail_nav(ui.get_detail_nav().wrapping_add(1));
    ui.set_screen(2);
    // The library's copy (or the answer cache's, or at least the card).
    let kept = app.library.detail(id).or_else(|| app.client.item_cached(id)).or_else(|| app.library.item(id));
    if let Some(item) = kept {
        show(app, generation, item, false);
    }
    fetch(app, generation, id);
}

/// The title again from the network, the page as it is (after playing).
/// Watched marks set by the viewer: on this computer at once; to kino.pub
/// (unless anonymous) as toggles where its mark differs.
pub fn mark(app: &Rc<App>, season: Option<i32>, number: Option<i32>, watched: bool) {
    let Some(item) = app.detail.borrow().item.clone() else { return };
    let mut targets: Vec<(i32, &Video)> = Vec::new();
    match season {
        Some(s) => {
            for x in item.seasons.iter().filter(|x| x.number == s) {
                for e in x.episodes.iter().filter(|e| number.is_none_or(|n| n == e.number)) {
                    targets.push((s, e));
                }
            }
        }
        None => targets.extend(item.videos.iter().map(|v| (0, v))),
    }
    let now = kinopub_core::library::now();
    for (s, v) in targets {
        if self::watched(v) == watched {
            continue;
        }
        app.library.put_progress(&kinopub_core::library::Progress {
            item: item.id,
            season: s,
            video: v.number,
            // Unwatched: from the start; watched: where it was.
            time: if watched { v.watching.time } else { 0 },
            duration: v.duration,
            watched,
            changed: now,
        });
        if !crate::settings::anonymous() {
            let mut q = vec![("id", item.id.to_string()), ("video", v.number.to_string())];
            if s > 0 {
                q.push(("season", s.to_string()));
            }
            app.library.queue("watching/toggle", &q);
        }
    }
    if !crate::settings::anonymous() {
        crate::library_sync::outbox();
    }
    // The page again from the item kept, with the marks over it.
    let generation = app.detail.borrow().generation;
    show(app, generation, item, true);
    crate::home::progress_changed(app);
    crate::library_sync::mine();
}

/// The season shown, saved on disk (checks).
pub fn download_shown_season(app: &Rc<App>) {
    let Some(ui) = app.ui.upgrade() else { return };
    let season = app.detail.borrow().item.as_ref().and_then(|i| i.seasons.get(ui.get_season().max(0) as usize).map(|s| s.number));
    download(app, season, None, false);
}

/// Saved on disk by hand: an episode, a season (`number` none), the film
/// (`season` none), or the next episode to watch (`next`).
pub fn download(app: &Rc<App>, season: Option<i32>, number: Option<i32>, next: bool) {
    let Some(item) = app.detail.borrow().item.clone() else { return };
    let (season, numbers): (Option<i32>, Vec<i32>) = if next {
        match next_up(&item) {
            Some(n) => (n.season, vec![n.number]),
            None => return,
        }
    } else {
        (season, number.into_iter().collect())
    };
    let n = crate::player::download(app, &item, season, &numbers);
    watch_downloads(app);
    if let Some(ui) = app.ui.upgrade() {
        ui.set_detail_note(match n {
            0 => "Нечего скачивать".into(),
            1 => "Скачивается в фоне; потом играет без сети".into(),
            n => format!("Скачивается в фоне: {n} видео").into(),
        });
        let weak = app.ui.clone();
        slint::Timer::single_shot(std::time::Duration::from_secs(4), move || {
            if let Some(ui) = weak.upgrade() {
                ui.set_detail_note("".into());
            }
        });
    }
}

pub fn refresh(app: &Rc<App>) {
    let (generation, id) = {
        let mut s = app.detail.borrow_mut();
        s.fresh = false;
        (s.generation, s.id)
    };
    fetch(app, generation, id);
}

fn fetch(app: &Rc<App>, generation: u64, id: i64) {
    let (client, weak, lib) = (app.client.clone(), app.ui.clone(), app.library.clone());
    crate::bg::run(move || match client.get_json(&format!("items/{id}"), &[]).and_then(|v| {
        let item: Item = serde_json::from_value(v["item"].clone()).map_err(|e| Error::Format(e.to_string()))?;
        lib.put_detail(id, &v["item"]);
        Ok(item)
    }) {
        Ok(item) => on_ui(&weak, move |_| with_app(|app| show(app, generation, item, true))),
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
    app.detail.borrow().downloads.stop();
    let Some(ui) = app.ui.upgrade() else { return };
    if ui.get_detail_leaving() {
        return;
    }
    // The page goes out, then home is the screen.
    ui.set_detail_leaving(true);
    let weak = app.ui.clone();
    slint::Timer::single_shot(std::time::Duration::from_millis(230), move || {
        let Some(ui) = weak.upgrade() else { return };
        if !ui.get_detail_leaving() {
            return;
        }
        ui.set_detail_leaving(false);
        if ui.get_screen() == 2 {
            ui.set_screen(1);
        }
        with_app(|app| home_again(app, &ui));
    });
}

/// Home is shown again: its banner's trailer.
fn home_again(app: &Rc<App>, ui: &crate::AppWindow) {
    let heroes = ui.get_heroes();
    if let Some(h) = slint::Model::row_data(&heroes, ui.get_hero_index().max(0) as usize) {
        crate::player::hero_shown(app, h.id);
    }
}

pub fn retry(app: &Rc<App>) {
    let id = app.detail.borrow().id;
    open(app, id);
}

fn show(app: &Rc<App>, generation: u64, mut item: Item, fresh: bool) {
    let _t = kinopub_core::trace::span("detail::show");
    let Some(ui) = app.ui.upgrade() else { return };
    if app.detail.borrow().generation != generation {
        return;
    }
    overlay(app, &mut item, fresh);
    // The same title again (kept, then fresh): its art and season stay.
    let again = app.detail.borrow().item.as_ref().is_some_and(|i| i.id == item.id);
    let old = ui.get_detail();
    let next = next_up(&item);
    let (title, original) = split_title(&item.title);
    let model = |v: Vec<Fact>| ModelRc::from(Rc::new(VecModel::from(v)));
    ui.set_people(ModelRc::from(Rc::new(VecModel::from(people(&item)))));
    ui.set_facts(model(facts(&item)));
    ui.set_languages(model(languages(&item)));
    ui.set_quality_facts(model(quality(&item)));
    if !again {
        similar(app, generation, item.id);
        crate::player::page_shown(app, item.id);
    }
    let extra_item = item.clone();
    ui.set_detail(Detail {
        id: item.id as i32,
        title: title.into(),
        original: original.into(),
        kind_line: kind_line(&item).into(),
        next_line: next.as_ref().and_then(|n| next_line(&item, n)).unwrap_or_default().into(),
        chips: ModelRc::from(Rc::new(VecModel::from(chips(&item).into_iter().map(Into::into).collect::<Vec<slint::SharedString>>()))),
        play_progress: next.as_ref().map_or(0., |n| n.progress),
        info: short_info(&item).into(),
        plot: item.plot.clone().into(),
        cast: item.cast.clone().into(),
        director: item.director.clone().into(),
        imdb: item.imdb_rating.filter(|r| *r > 0.).map(|r| format!("IMDb {r:.1}")).unwrap_or_default().into(),
        kp: item.kinopoisk_rating.filter(|r| *r > 0.).map(|r| format!("КП {r:.1}")).unwrap_or_default().into(),
        art: if again { old.art.clone() } else { Default::default() },
        loaded: again && old.loaded,
        series: item.is_series(),
        play_label: next.as_ref().map(|n| n.label.clone()).unwrap_or_default().into(),
        play_note: next.as_ref().map(|n| n.note.clone()).unwrap_or_default().into(),
        saved: app.library.is_listed(if item.is_series() { "follows" } else { "saved" }, item.id),
        watched: !item.is_series() && !item.videos.is_empty() && item.videos.iter().all(watched),
        logo: if again { old.logo.clone() } else { Default::default() },
        has_logo: again && old.has_logo,
    });
    ui.set_detail_loading(false);
    ui.set_detail_error("".into());
    let art = if item.posters.wide.is_empty() { &item.posters.big } else { &item.posters.wide };
    let weak = app.ui.clone();
    if !(again && old.loaded) {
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
    }
    // KINOPUB_PLAY: play at once (checks).
    static PLAYED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    let autoplay = fresh && std::env::var_os("KINOPUB_PLAY").is_some() && !PLAYED.swap(true, std::sync::atomic::Ordering::Relaxed);
    if item.is_series() {
        let labels: Vec<slint::SharedString> = item
            .seasons
            .iter()
            .map(|s| if s.title.is_empty() || s.title.chars().all(|c| c.is_ascii_digit()) { format!("Сезон {}", s.number) } else { s.title.clone() }.into())
            .collect();
        ui.set_seasons(ModelRc::from(Rc::new(VecModel::from(labels))));
        // Open on the season of the episode to watch next; a refresh keeps
        // the one the viewer picked.
        let picked = app.detail.borrow().season_picked;
        let next_ep = next.as_ref().and_then(|n| n.season.map(|s| (s, n.number)));
        let start = if again && picked {
            ui.get_season().max(0) as usize
        } else {
            next_ep.and_then(|(s, _)| item.seasons.iter().position(|x| x.number == s)).unwrap_or(0)
        };
        set_item(app, item, fresh);
        show_season(app, start as i32, next_ep);
    } else {
        set_item(app, item, fresh);
    }
    // Play asked for while only the kept item was there. (Taken first: the
    // borrow must end before `play` looks at the page again.)
    let want = if fresh { app.detail.borrow_mut().want.take() } else { None };
    if let Some(want) = want {
        play(app, want);
    }
    if autoplay && fresh {
        play(app, Want::Next);
    }
    // Last: the open databases' cast, logo and facts over kino.pub's (each
    // time: a refresh put kino.pub's list back and the photos went).
    extras(app, generation, &extra_item);
}

/// An episode's name: kino.pub's, unless it says nothing and TMDB knows
/// the Russian one.
fn episode_title(extra: &Option<kinopub_core::extras::EpisodeInfo>, e: &Video) -> String {
    let kino = e.title.trim();
    let plain = kino.is_empty() || kinopub_core::extras::plain_episode_name(kino);
    match extra {
        Some(x) if plain && !kinopub_core::extras::plain_episode_name(&x.title) => x.title.clone(),
        _ if kino.is_empty() => format!("Серия {}", e.number),
        _ => kino.to_string(),
    }
}

/// «2026-12-12» → «12 декабря 2026».
pub fn ru_date(date: &str) -> String {
    const MONTHS: [&str; 12] = ["января", "февраля", "марта", "апреля", "мая", "июня", "июля", "августа", "сентября", "октября", "ноября", "декабря"];
    let mut it = date.split('-').map(|p| p.parse::<usize>().ok());
    match (it.next().flatten(), it.next().flatten(), it.next().flatten()) {
        (Some(y), Some(m), Some(d)) if (1..=12).contains(&m) => format!("{d} {} {y}", MONTHS[m - 1]),
        _ => date.to_string(),
    }
}

/// The viewer picked a season.
pub fn pick_season(app: &Rc<App>, index: i32) {
    app.detail.borrow_mut().season_picked = true;
    show_season(app, index, None);
}

/// Season `index`'s episodes, the row scrolled to `focus` (season, number)
/// if it is in it.
fn show_season(app: &Rc<App>, index: i32, focus: Option<(i32, i32)>) {
    let Some(ui) = app.ui.upgrade() else { return };
    let (generation, season) = {
        let s = app.detail.borrow();
        let Some(season) = s.item.as_ref().and_then(|i| i.seasons.get(index.max(0) as usize)).cloned() else { return };
        (s.generation, season)
    };
    let known = app.detail.borrow().extras.as_ref().map(|x| x.episodes.clone()).unwrap_or_default();
    let extra_of = |season: i32, number: i32| known.iter().find(|x| x.season == season && x.number == number).cloned();
    ui.set_season(index);
    let model = Rc::new(VecModel::from(
        season
            .episodes
            .iter()
            .map(|e| Episode {
                season: season.number,
                number: e.number,
                title: episode_title(&extra_of(season.number, e.number), e).into(),
                info: episode_info(e).into(),
                thumb: Default::default(),
                loaded: false,
                progress: progress(e),
                watched: watched(e),
                dl: 0,
                dl_progress: 0.,
            })
            .collect::<Vec<_>>(),
    ));
    ui.set_episodes(ModelRc::from(model.clone()));
    app.detail.borrow_mut().episodes = Some(model);
    watch_downloads(app);
    let at = focus
        .filter(|(s, _)| *s == season.number)
        .and_then(|(_, n)| season.episodes.iter().position(|e| e.number == n))
        .unwrap_or(0);
    ui.set_episode_focus(at as i32);
    ui.set_season_watched(!season.episodes.is_empty() && season.episodes.iter().all(watched));
    ui.set_episode_focus_tick(ui.get_episode_focus_tick().wrapping_add(1));
    for (i, e) in season.episodes.iter().enumerate() {
        let weak = app.ui.clone();
        let still = extra_of(season.number, e.number).map(|x| x.still).filter(|s| !s.is_empty());
        let thumb = if e.thumbnail.is_empty() { still.unwrap_or_default() } else { e.thumbnail.clone() };
        app.images.load(&thumb, 576, move |px| {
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

/// The season's episodes marked queued, downloading or saved; looked at
/// again every second while any waits or downloads.
fn watch_downloads(app: &Rc<App>) {
    if mark_downloads(app) {
        let s = app.detail.borrow();
        if !s.downloads.running() {
            s.downloads.start(slint::TimerMode::Repeated, std::time::Duration::from_secs(1), || {
                with_app(|app| {
                    if !mark_downloads(app) {
                        app.detail.borrow().downloads.stop();
                    }
                });
            });
        }
    }
}

/// Marks the shown episodes; true while any waits or downloads.
fn mark_downloads(app: &Rc<App>) -> bool {
    let s = app.detail.borrow();
    let (Some(item), Some(model)) = (s.item.as_ref(), s.episodes.as_ref()) else { return false };
    let mut busy = false;
    let rows: Vec<_> = (0..model.row_count()).filter_map(|i| model.row_data(i)).collect();
    let states = crate::downloads::states_of(&rows.iter().map(|r| format!("{}-{}-{}-", item.id, r.season, r.number)).collect::<Vec<_>>());
    for (i, (mut row, state)) in rows.into_iter().zip(states).enumerate() {
        let (dl, p) = state.code();
        busy |= dl == 1 || dl == 2;
        if row.dl != dl || (row.dl_progress - p).abs() > 0.005 {
            row.dl = dl;
            row.dl_progress = p;
            model.set_row_data(i, row);
        }
    }
    busy
}

fn set_item(app: &Rc<App>, item: Item, fresh: bool) {
    let mut s = app.detail.borrow_mut();
    s.item = Some(item);
    s.fresh = fresh;
}

/// A play button: now with a fresh item, or once it comes.
pub fn play(app: &Rc<App>, want: Want) {
    let fresh = app.detail.borrow().fresh;
    if !fresh {
        app.detail.borrow_mut().want = Some(want);
        if let Some(ui) = app.ui.upgrade() {
            ui.set_detail_loading(true);
        }
        return;
    }
    let Some(item) = item(app) else { return };
    // In a room («Вместе»): it starts there, for everyone.
    let start = |season: Option<i32>, number: i32, resume: i64| {
        if crate::together::in_room() {
            crate::together::start_here(app, item.id, season, number, resume);
        }
        crate::player::play(app, &item, season, number, resume);
    };
    match want {
        Want::Next => {
            if let Some((_, season, number, resume)) = play_target(app) {
                start(season, number, resume);
            }
        }
        Want::Episode(s, e) => {
            let resume = resume_of(&item, s, e);
            start(Some(s), e, resume);
        }
        Want::At(s, e, at) => {
            crate::player::play(app, &item, (s > 0).then_some(s as i32), e as i32, at);
        }
    }
}

/// Where the viewer stopped, from this computer: it goes over kino.pub's
/// (sent there later, or not yet). A fresh answer's own marks fill in what
/// this computer has not seen (watched elsewhere).
fn overlay(app: &Rc<App>, item: &mut Item, fresh: bool) {
    let local = app.library.progress(item.id);
    let id = item.id;
    let apply = |season: i32, v: &mut Video| {
        if let Some(p) = local.iter().find(|p| p.season == season && p.video == v.number) {
            v.watching.time = p.time;
            v.watching.status = if p.watched { 1 } else { 0 };
            v.watched = if p.watched { 1 } else { 0 };
        } else if fresh && (v.watching.time > 0 || v.watched == 1) {
            app.library.put_progress(&kinopub_core::library::Progress {
                item: id,
                season,
                video: v.number,
                time: v.watching.time,
                duration: v.duration,
                watched: v.watched == 1 || v.watching.status == 1,
                // Older than anything watched here.
                changed: 0,
            });
        }
    };
    for s in &mut item.seasons {
        let n = s.number;
        for e in &mut s.episodes {
            apply(n, e);
        }
    }
    for v in &mut item.videos {
        apply(0, v);
    }
}

/// «+» / «✓»: a series followed (its new episodes in «Моё»), a film kept
/// for later — the viewer's own lists, not kino.pub's bookmarks.
pub fn save(app: &Rc<App>) {
    let Some(item) = item(app) else { return };
    let list = if item.is_series() { "follows" } else { "saved" };
    let on = !app.library.is_listed(list, item.id);
    app.library.set_listed(list, item.id, on);
    crate::library_sync::mine();
    crate::home::bookmarks_changed(app);
    if let Some(ui) = app.ui.upgrade() {
        let mut d = ui.get_detail();
        d.saved = on;
        ui.set_detail(d);
    }
}

pub fn save_in(app: &Rc<App>, index: i32) {
    let id = app.detail.borrow().id;
    if let Some((folder, _)) = app.library.folders().get(index.max(0) as usize) {
        toggle(app, *folder, id);
    }
    save(app);
}

fn toggle(app: &Rc<App>, folder: i64, item: i64) {
    let inside = !app.library.folders_of(item).contains(&folder);
    app.library.set_in_folder(folder, item, inside);
    if !crate::settings::anonymous() {
        let path = if inside { "post:bookmarks/add" } else { "post:bookmarks/remove-item" };
        app.library.queue(path, &[("item", item.to_string()), ("folder", folder.to_string())]);
        crate::library_sync::outbox();
    }
    crate::home::bookmarks_changed(app);
    if let Some(ui) = app.ui.upgrade() {
        let mut d = ui.get_detail();
        d.saved = !app.library.folders_of(item).is_empty();
        ui.set_detail(d);
    }
}

/// A room's playback here: the title opened (fresh links) and played at
/// `at` s.
pub fn play_at(app: &Rc<App>, id: i64, season: i64, episode: i64, at: i64) {
    let open_here = app.detail.borrow().id == id;
    if !open_here {
        open(app, id);
    }
    play(app, Want::At(season, episode, at));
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
        .filter(|e| e.watching.time > 5 && (e.duration <= 0 || e.watching.time < e.duration - 20))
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
    /// How far into it, 0..1 (0: from the start).
    progress: f32,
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

fn through(v: &Video) -> f32 {
    if started(v) && v.duration > 0 { (v.watching.time as f32 / v.duration as f32).clamp(0.02, 1.) } else { 0. }
}

/// «осталось…» → «Осталось…».
fn capital(s: &str) -> String {
    let mut c = s.chars();
    c.next().map(|f| f.to_uppercase().chain(c).collect()).unwrap_or_default()
}

fn left(v: &Video) -> String {
    let min = ((v.duration - v.watching.time).max(0) + 59) / 60;
    format!("осталось {min} мин")
}

fn next_up(item: &Item) -> Option<Next> {
    if !item.is_series() {
        let v = item.videos.first()?;
        return Some(if started(v) {
            Next { season: None, number: v.number.max(1), resume: v.watching.time, label: "Продолжить".into(), note: capital(&left(v)), progress: through(v) }
        } else {
            Next {
                season: None,
                number: v.number.max(1),
                resume: 0,
                label: if watched(v) { "Смотреть снова" } else { "Смотреть" }.into(),
                note: String::new(),
                progress: 0.,
            }
        });
    }
    let all: Vec<(i32, &Video)> = item.seasons.iter().flat_map(|s| s.episodes.iter().map(move |e| (s.number, e))).collect();
    let (first_s, first) = *all.first()?;
    let tag = |s: i32, e: &Video| format!("С{s} Э{}", e.number);
    // Where the viewer stopped: the last started episode; else the one
    // after the last watched; all watched: from the start.
    if let Some((s, e)) = all.iter().rev().find(|(_, e)| started(e)) {
        return Some(Next { season: Some(*s), number: e.number, resume: e.watching.time, label: format!("Продолжить · {}", tag(*s, e)), note: capital(&left(e)), progress: through(e) });
    }
    match all.iter().rposition(|(_, e)| watched(e)) {
        None => Some(Next { season: Some(first_s), number: first.number, resume: 0, label: format!("Смотреть · {}", tag(first_s, first)), note: String::new(), progress: 0. }),
        Some(i) if i + 1 < all.len() => {
            let (s, e) = all[i + 1];
            Some(Next { season: Some(s), number: e.number, resume: 0, label: format!("Смотреть · {}", tag(s, e)), note: "Следующая серия".into(), progress: 0. })
        }
        Some(_) => Some(Next { season: Some(first_s), number: first.number, resume: 0, label: "Смотреть снова".into(), note: String::new(), progress: 0. }),
    }
}

fn episode_info(e: &Video) -> String {
    let mut s = if e.duration > 0 { format!("{} мин", (e.duration + 30) / 60) } else { String::new() };
    if started(e) {
        s = format!("{s} · {}", left(e));
    }
    s
}

/// «Сериал · Комедия · Мультфильм».
fn kind_line(i: &Item) -> String {
    let kind = match i.kind.as_str() {
        "movie" => "Фильм",
        "serial" => "Сериал",
        "docuserial" => "Документальный сериал",
        "documovie" => "Документальный фильм",
        "tvshow" => "ТВ-шоу",
        "concert" => "Концерт",
        "3d" => "Фильм 3D",
        "4k" => "Фильм 4K",
        _ => "",
    };
    std::iter::once(kind.to_string()).chain(i.genres.iter().take(3).map(|g| g.title.clone())).filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · ")
}

/// «С29, Э5 · Мы будем клубными»: the episode play starts.
fn next_line(i: &Item, n: &Next) -> Option<String> {
    let s = n.season?;
    let e = i.seasons.iter().find(|x| x.number == s)?.episodes.iter().find(|e| e.number == n.number)?;
    Some(if e.title.trim().is_empty() { format!("С{s}, Э{}", e.number) } else { format!("С{s}, Э{} · {}", e.number, e.title.trim()) })
}

/// «1997 · 22 мин».
fn short_info(i: &Item) -> String {
    let mut parts: Vec<String> = vec![];
    if i.year > 0 {
        parts.push(i.year.to_string());
    }
    let secs = if i.duration.average > 0 { i.duration.average } else { i.videos.first().map_or(0, |v| v.duration) };
    if secs > 0 {
        let (h, m) = (secs / 3600, (secs % 3600 + 30) / 60);
        parts.push(if h > 0 { format!("{h} ч {m} мин") } else { format!("{m} мин") });
    }
    if let Some(c) = i.countries.first() {
        parts.push(c.title.clone());
    }
    parts.join(" · ")
}

/// The first video (a movie's, a series' first episode): what the chips
/// and the facts tell.
fn sample(i: &Item) -> Option<&Video> {
    i.videos.first().or_else(|| i.seasons.first().and_then(|s| s.episodes.first()))
}

/// «4K», «1080p», «5.1», «СУБ».
fn chips(i: &Item) -> Vec<String> {
    let mut out = vec![];
    if let Some(v) = sample(i) {
        if let Some(f) = v.files.first() {
            out.push(if f.w >= 3000 { "4K".into() } else { f.quality.clone() });
        }
        if v.audios.iter().any(|a| a.channels >= 6) {
            out.push("5.1".into());
        }
        if !v.subtitles.is_empty() {
            out.push("СУБ".into());
        }
    }
    out
}

/// The cast, then the directors, as circles with initials.
fn people(i: &Item) -> Vec<crate::Person> {
    let split = |s: &str| s.split(',').map(str::trim).filter(|n| !n.is_empty()).map(str::to_string).collect::<Vec<_>>();
    let initials = |n: &str| n.split_whitespace().take(2).filter_map(|w| w.chars().next()).collect::<String>().to_uppercase();
    let mut out: Vec<crate::Person> = split(&i.cast)
        .into_iter()
        .take(16)
        .map(|n| crate::Person { initials: initials(&n).into(), name: n.into(), role: "".into(), photo: Default::default(), has_photo: false })
        .collect();
    out.extend(split(&i.director).into_iter().take(3).map(|n| crate::Person {
        initials: initials(&n).into(),
        name: n.into(),
        role: "Режиссёр".into(),
        photo: Default::default(),
        has_photo: false,
    }));
    out
}

fn fact(label: &str, value: String) -> Option<Fact> {
    (!value.trim().is_empty()).then(|| Fact { label: label.into(), value: value.into() })
}

/// «Информация»: year, length, countries, ratings.
fn facts(i: &Item) -> Vec<Fact> {
    let join = |v: &[kinopub_core::Named]| v.iter().map(|n| n.title.clone()).collect::<Vec<_>>().join(", ");
    let secs = if i.duration.average > 0 { i.duration.average } else { sample(i).map_or(0, |v| v.duration) };
    let mut ratings = vec![];
    if let Some(r) = i.imdb_rating.filter(|r| *r > 0.) {
        ratings.push(format!("IMDb {r:.1}"));
    }
    if let Some(r) = i.kinopoisk_rating.filter(|r| *r > 0.) {
        ratings.push(format!("КиноПоиск {r:.1}"));
    }
    [
        fact("Год выхода", if i.year > 0 { i.year.to_string() } else { String::new() }),
        fact(if i.is_series() { "Длительность серии" } else { "Длительность" }, if secs > 0 { format!("{} мин", (secs + 30) / 60) } else { String::new() }),
        fact(if i.countries.len() > 1 { "Страны" } else { "Страна" }, join(&i.countries)),
        fact("Жанры", join(&i.genres)),
        fact("Рейтинги", ratings.join(" · ")),
        fact("Сезонов", if i.is_series() && !i.seasons.is_empty() { i.seasons.len().to_string() } else { String::new() }),
    ]
    .into_iter()
    .flatten()
    .collect()
}

/// «Языки»: the voices and the subtitles of the first video.
fn languages(i: &Item) -> Vec<Fact> {
    let Some(v) = sample(i) else { return vec![] };
    let mut voices: Vec<String> = vec![];
    for a in &v.audios {
        let name = a.author.as_ref().map(|x| x.title.clone()).filter(|s| !s.is_empty()).or_else(|| a.kind.as_ref().map(|x| x.title.clone())).unwrap_or_default();
        if !name.is_empty() && !voices.contains(&name) {
            voices.push(name);
        }
    }
    let mut subs: Vec<String> = vec![];
    for s in &v.subtitles {
        let name = crate::player::lang_name(&s.lang);
        if !subs.contains(&name) {
            subs.push(name);
        }
    }
    [fact("Озвучка", voices.join(", ")), fact("Субтитры", subs.join(", "))].into_iter().flatten().collect()
}

/// «Качество»: the picture's sizes, the sound.
fn quality(i: &Item) -> Vec<Fact> {
    let Some(v) = sample(i) else { return vec![] };
    let sizes = v.files.iter().map(|f| f.quality.clone()).collect::<Vec<_>>().join(", ");
    let sound = if v.audios.iter().any(|a| a.channels >= 6) { "5.1 и стерео" } else { "Стерео" };
    [fact("Видео", sizes), fact("Звук", if v.audios.is_empty() { String::new() } else { sound.into() })].into_iter().flatten().collect()
}

/// The logo, the cast with photos and roles, awards and writers from the
/// open databases (when the settings allow).
fn extras(app: &Rc<App>, generation: u64, item: &Item) {
    if !crate::settings::get().extras || item.imdb <= 0 {
        return;
    }
    let (imdb, series, directors) = (item.imdb, item.is_series(), item.director.clone());
    // Seen before: at once, no blink from kino.pub's list to IMDb's.
    if let Some(e) = crate::extras::kept(imdb) {
        show_extras(app, generation, e, &directors);
        return;
    }
    let weak = app.ui.clone();
    crate::bg::run(move || {
        let Some(e) = crate::extras::get(imdb, series) else { return };
        on_ui(&weak, move |_| with_app(|app| show_extras(app, generation, e, &directors)));
    });
}

fn show_extras(app: &Rc<App>, generation: u64, e: crate::extras::Extras, directors: &str) {
    let _t = kinopub_core::trace::span("detail::show_extras");
    let Some(ui) = app.ui.upgrade() else { return };
    if app.detail.borrow().generation != generation {
        return;
    }
    let had_episodes = app.detail.borrow().extras.as_ref().is_some_and(|x| !x.episodes.is_empty());
    app.detail.borrow_mut().extras = Some(e.clone());
    // The season shown again with TMDB's names and stills.
    if !had_episodes && !e.episodes.is_empty() && app.detail.borrow().episodes.is_some() {
        show_season(app, ui.get_season(), None);
    }
    // TMDB's recommendations kino.pub has, after its own similar ones.
    // Looked up off the UI thread (the catalog, by IMDb number).
    if !e.similar.is_empty() {
        let (lib, weak, wanted) = (app.library.clone(), app.ui.clone(), e.similar.clone());
        crate::bg::run(move || {
            let found = lib.items_by_imdb(&wanted);
            on_ui(&weak, move |_| {
                with_app(|app| {
                    if app.detail.borrow().generation != generation {
                        return;
                    }
                    let model = app.detail.borrow().similar.clone();
                    if let Some(model) = model {
                        let have: std::collections::HashSet<i32> = (0..model.row_count()).filter_map(|i| model.row_data(i)).map(|c| c.id).collect();
                        let me = app.detail.borrow().id;
                        let more: Vec<_> = found.iter().filter(|i| i.id != me && !have.contains(&(i.id as i32))).map(|i| crate::home::card(i, false)).collect();
                        crate::home::fill(app, &model, more, false, crate::home::Target::Similar { generation });
                    }
                })
            });
        });
    }
    let pic = |url: &str, width: u32, put: Box<dyn Fn(&crate::AppWindow, slint::Image) + Send>| {
        let weak = app.ui.clone();
        app.images.load(url, width, move |px| {
            on_ui(&weak, move |ui| {
                with_app(|app| {
                    if app.detail.borrow().generation == generation {
                        put(&ui, slint::Image::from_rgba8(px));
                    }
                })
            })
        });
    };
    if !e.logo.is_empty() {
        pic(&e.logo, 900, Box::new(|ui, img| {
            let mut d = ui.get_detail();
            d.logo = img;
            d.has_logo = true;
            ui.set_detail(d);
        }));
    }
    // The cast with photos, then the directors (IMDb's, or kino.pub's).
    if !e.cast.is_empty() {
        let mut crew = e.directors.clone();
        if crew.is_empty() {
            crew = directors
                .split(',')
                .map(str::trim)
                .filter(|n| !n.is_empty())
                .take(3)
                .map(|n| crate::extras::Actor { name: n.into(), role: "Режиссёр".into(), photo: String::new() })
                .collect();
        }
        let everyone: Vec<&crate::extras::Actor> = e.cast.iter().take(20).chain(crew.iter().take(3)).collect();
        let initials = |n: &str| n.split_whitespace().take(2).filter_map(|w| w.chars().next()).collect::<String>().to_uppercase();
        let people: Vec<crate::Person> = everyone
            .iter()
            .map(|a| crate::Person {
                initials: initials(&a.name).into(),
                name: a.name.as_str().into(),
                role: a.role.as_str().into(),
                photo: Default::default(),
                has_photo: false,
            })
            .collect();
        let model = Rc::new(VecModel::from(people));
        ui.set_people(ModelRc::from(model.clone()));
        for (i, a) in everyone.iter().enumerate() {
            if a.photo.is_empty() {
                continue;
            }
            let weak = app.ui.clone();
            app.images.load(&a.photo, 240, move |px| {
                on_ui(&weak, move |ui| {
                    with_app(|app| {
                        if app.detail.borrow().generation != generation {
                            return;
                        }
                        let people = ui.get_people();
                        if let Some(mut p) = people.row_data(i) {
                            p.photo = slint::Image::from_rgba8(px);
                            p.has_photo = true;
                            people.set_row_data(i, p);
                        }
                    })
                })
            });
        }
    }
    // Awards and writers among the facts.
    let facts = ui.get_facts();
    let mut rows: Vec<Fact> = (0..facts.row_count()).filter_map(|i| facts.row_data(i)).collect();
    if let Some(f) = fact("Сценаристы", e.writers.clone()) {
        rows.push(f);
    }
    if let Some(f) = fact("Награды", e.awards.clone()) {
        rows.push(f);
    }
    if let Some(f) = fact("Статус", e.status.clone()) {
        rows.push(f);
    }
    if let Some(n) = &e.next {
        let title = if n.title.is_empty() || kinopub_core::extras::plain_episode_name(&n.title) { String::new() } else { format!(" «{}»", n.title) };
        if let Some(f) = fact("Следующая серия", format!("С{} Э{}{title} — {}", n.season, n.number, ru_date(&n.date))) {
            rows.push(f);
        }
    }
    ui.set_facts(ModelRc::from(Rc::new(VecModel::from(rows))));
}

/// «Похожее»: kino.pub's similar titles, from the answer cache at once.
fn similar(app: &Rc<App>, generation: u64, id: i64) {
    let _t = kinopub_core::trace::span("detail::similar");
    let Some(ui) = app.ui.upgrade() else { return };
    let model = Rc::new(VecModel::<crate::Card>::default());
    ui.set_similar(ModelRc::from(model.clone()));
    app.detail.borrow_mut().similar = Some(model);
    let path = format!("items/similar");
    let query = [("id", id.to_string())];
    if let Some(page) = app.client.cached::<kinopub_core::Page<Item>>(&path, &query) {
        show_similar(app, generation, page.items);
        return;
    }
    let (client, weak, lib) = (app.client.clone(), app.ui.clone(), app.library.clone());
    crate::bg::run(move || {
        if let Ok(v) = client.get_json(&path, &query) {
            let raw = v["items"].as_array().cloned().unwrap_or_default();
            let _ = lib.put_items(&raw);
            let items: Vec<Item> = raw.into_iter().filter_map(|i| serde_json::from_value(i).ok()).collect();
            on_ui(&weak, move |_| with_app(|app| show_similar(app, generation, items)));
        }
    });
}

fn show_similar(app: &Rc<App>, generation: u64, items: Vec<Item>) {
    let _t = kinopub_core::trace::span("detail::show_similar");
    let model = {
        let s = app.detail.borrow();
        if s.generation != generation {
            return;
        }
        let Some(m) = s.similar.clone() else { return };
        m
    };
    let cards = items.iter().map(|i| crate::home::card(i, false)).collect();
    crate::home::fill(app, &model, cards, false, crate::home::Target::Similar { generation });
}

/// The similar titles' cards of page `generation`, if still shown.
pub fn similar_cards(app: &Rc<App>, generation: u64) -> Option<Rc<VecModel<crate::Card>>> {
    let s = app.detail.borrow();
    (s.generation == generation).then(|| s.similar.clone()).flatten()
}

/// «2014 · Фантастика, Драма · США · 2 ч 49 мин».
#[allow(dead_code)]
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
        assert_eq!((n.number, n.resume, n.note.as_str()), (2, 1200, "Осталось 30 мин"));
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
