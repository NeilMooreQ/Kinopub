//! The pages under the top bar: Главная, Фильмы, Сериалы — a banner of what
//! is watched now, then shelves; Фильмы and Сериалы without anime, which
//! has a page of its own (series and movies alike, from the catalog) — and
//! Моё: what the viewer watches, follows and keeps for later (their own, on
//! this computer or on the household server), then kino.pub's bookmark
//! folders when not anonymous. Each
//! shelf shows what was kept from the last time at once, then the fresh list
//! from its own worker (replacing the cards only if the list changed); art
//! follows, card by card. A page stays loaded: going back to it is instant.
use crate::{App, Card, Hero, Shelf, on_ui, with_app};
use kinopub_core::{Client, ContentType, Error, Feed, Item, library::Library};
use slint::{Model, ModelRc, VecModel};
use std::rc::Rc;

pub const HOME: usize = 0;
pub const MOVIES: usize = 1;
pub const SERIES: usize = 2;
pub const ANIME: usize = 3;
pub const BOOKMARKS: usize = 4;
pub const SEARCH: usize = 5;
/// An own list's page (under «Моё»; see `lists`).
pub const LIST: usize = 6;

#[derive(Clone, Copy)]
enum Source {
    /// Series with new episodes, then movies started.
    Watching,
    /// Only series with new episodes.
    NewEpisodes,
    Feed(Feed, ContentType),
    /// From the library (no request): anime by kind and order.
    Anime(Anime),
}

/// The anime page's rows.
#[derive(Clone, Copy)]
enum Anime {
    /// Series, the last updated first (a new episode).
    Series,
    /// Movies, the newest by year first.
    NewMovies,
    /// Movies, the most watched first.
    Movies,
    Top,
    Fresh,
}

/// The year now (near enough for «this year's»).
fn this_year() -> i32 {
    1970 + (kinopub_core::library::now() / 31_557_600) as i32
}

/// The genre kino.pub gives anime, series and movies alike.
const ANIME_GENRE: &str = "Аниме";

/// An anime title, by its genres; from a list that comes without them
/// («watching»), by the title's card in the catalog.
fn is_anime(i: &Item, lib: &Library) -> bool {
    let anime = |i: &Item| i.genres.iter().any(|g| g.title == ANIME_GENRE);
    if i.genres.is_empty() { lib.item(i.id).is_some_and(|c| anime(&c)) } else { anime(i) }
}

/// A title on a page: Фильмы and Сериалы leave anime to its own page.
fn shows(tab: usize, i: &Item, lib: &Library) -> bool {
    !matches!(tab, MOVIES | SERIES) || !is_anime(i, lib)
}

fn anime_filter(a: Anime) -> kinopub_core::library::Filter {
    use kinopub_core::library::{Filter, Sort};
    let year = this_year();
    let f = Filter { genre: ANIME_GENRE.into(), ..Default::default() };
    match a {
        Anime::Series => Filter { kinds: vec!["serial".into()], sort: Sort::Updated, ..f },
        Anime::NewMovies => Filter { kinds: vec!["movie".into()], sort: Sort::Year, ..f },
        Anime::Movies => Filter { kinds: vec!["movie".into()], sort: Sort::Popular, ..f },
        Anime::Top => Filter { min_rating: 7.5, sort: Sort::Rating, ..f },
        Anime::Fresh => Filter { year_from: year - 1, sort: Sort::Popular, ..f },
    }
}

/// How a shelf shows its cards (as the UI's Shelf.style).
pub const POSTERS: i32 = 0;
pub const WIDE: i32 = 1;
pub const TOP10: i32 = 2;
pub const TALL: i32 = 3;

/// A page's shelves: (title, style, where from).
fn shelves_of(tab: usize) -> Vec<(String, i32, Source)> {
    use ContentType::*;
    use Feed::*;
    let s = |t: &str, style: i32, src: Source| (t.to_string(), style, src);
    match tab {
        HOME => vec![
            s("Продолжить просмотр", WIDE, Source::Watching),
            s("Топ-10 фильмов сейчас", TOP10, Source::Feed(Hot, Movie)),
            s("Новые фильмы", POSTERS, Source::Feed(Fresh, Movie)),
            s("Кино на вечер", TALL, Source::Feed(Popular, Movie)),
            s("Топ-10 сериалов сейчас", TOP10, Source::Feed(Hot, Serial)),
            s("Новые сериалы", POSTERS, Source::Feed(Fresh, Serial)),
            s("Популярные сериалы", POSTERS, Source::Feed(Popular, Serial)),
            s("В 4K", POSTERS, Source::Feed(Fresh, FourK)),
        ],
        MOVIES => vec![
            s("Топ-10 сейчас", TOP10, Source::Feed(Hot, Movie)),
            s("Новинки", POSTERS, Source::Feed(Fresh, Movie)),
            s("Кино на вечер", TALL, Source::Feed(Popular, Movie)),
            s("В 4K", POSTERS, Source::Feed(Fresh, FourK)),
            s("Документальные", POSTERS, Source::Feed(Fresh, DocuMovie)),
            s("Концерты", POSTERS, Source::Feed(Fresh, Concert)),
        ],
        SERIES => vec![
            s("Новые серии", WIDE, Source::NewEpisodes),
            s("Топ-10 сейчас", TOP10, Source::Feed(Hot, Serial)),
            s("Новинки", POSTERS, Source::Feed(Fresh, Serial)),
            s("Популярные", TALL, Source::Feed(Popular, Serial)),
            s("Документальные сериалы", POSTERS, Source::Feed(Fresh, DocuSerial)),
            s("ТВ-шоу", POSTERS, Source::Feed(Fresh, TvShow)),
        ],
        ANIME => vec![
            s("Новые серии", POSTERS, Source::Anime(Anime::Series)),
            s("Новые фильмы", POSTERS, Source::Anime(Anime::NewMovies)),
            s("Популярное", TALL, Source::Anime(Anime::Fresh)),
            s("Высокий рейтинг", POSTERS, Source::Anime(Anime::Top)),
            s("Полнометражное", POSTERS, Source::Anime(Anime::Movies)),
        ],
        _ => vec![],
    }
}

/// The banner's lists for a page (none for bookmarks).
fn banner_of(tab: usize) -> Vec<ContentType> {
    match tab {
        HOME => vec![ContentType::Movie, ContentType::Serial],
        MOVIES => vec![ContentType::Movie],
        SERIES => vec![ContentType::Serial],
        _ => vec![],
    }
}

/// A page's models, kept to fill in art as it comes and to show again.
#[derive(Default)]
struct Page {
    /// Bumped on every load: late answers of an older load are dropped.
    generation: u64,
    loaded: bool,
    heroes: Option<Rc<VecModel<Hero>>>,
    shelves: Option<Rc<VecModel<Shelf>>>,
    cards: Vec<Rc<VecModel<Card>>>,
    /// Bookmarks: the folders the shelves after the fixed ones are for.
    folders: Vec<i64>,
    error: String,
}

#[derive(Default)]
pub struct Models {
    pages: [Page; 5],
    tab: usize,
    /// Where «Моё» was scrolled to when an own list's page opened from it
    /// (back there: the same place).
    mine_scroll: f32,
}

/// A card's data, off the UI thread.
pub struct CardData {
    pub(crate) id: i64,
    pub(crate) title: String,
    pub subtitle: String,
    pub(crate) art: String,
    pub(crate) badge: String,
    pub(crate) rank: i32,
    /// «Фильм · Драма · Боевик» (Top 10: the first genre).
    pub(crate) meta: String,
    /// 0..1 through (the app's own «continue»).
    pub(crate) progress: f32,
    /// The title's IMDb number (its poster from IMDb), 0 if unknown.
    pub(crate) imdb: i64,
    pub(crate) series: bool,
    /// Watched, at the end of an own list: quieter.
    pub(crate) dim: bool,
}

/// A row of «Моё» as built: its title and cards; for an own list, the list
/// (its id as text), how many are left after the title, the lists' heading
/// over it, and a note in place of no cards (with its button).
#[derive(Default)]
pub(crate) struct Row {
    pub title: String,
    pub style: i32,
    pub cards: Vec<CardData>,
    pub list: String,
    pub info: String,
    pub head: bool,
    pub note: String,
    pub action: String,
}

impl Row {
    fn plain(title: &str, style: i32, cards: Vec<CardData>) -> Row {
        Row { title: title.into(), style, cards, ..Default::default() }
    }
}

struct HeroData {
    rank: i32,
    id: i64,
    title: String,
    info: String,
    badge: String,
    note: String,
    plot: String,
    art: String,
    imdb: i64,
    series: bool,
}

/// The top bar's tab: a page (loaded the first time), or search.
pub fn pick_tab(app: &Rc<App>, tab: usize) {
    let Some(ui) = app.ui.upgrade() else { return };
    // Back from an own list's page: «Моё» where it was, as it is now.
    let from_list = tab == BOOKMARKS && ui.get_tab() == LIST as i32;
    crate::nav::visit(app, crate::nav::Place::Tab(tab));
    crate::player::stop_trailer(app);
    ui.set_tab(tab as i32);
    if tab == SEARCH {
        crate::search::load_facets(app);
        return;
    }
    app.home.borrow_mut().tab = tab;
    let shown = {
        let m = app.home.borrow();
        let p = &m.pages[tab];
        (p.loaded || (from_list && p.shelves.is_some())).then(|| (p.heroes.clone(), p.shelves.clone(), p.error.clone(), p.loaded))
    };
    match shown {
        Some((heroes, shelves, error, loaded)) => {
            ui.set_heroes(heroes.map(ModelRc::from).unwrap_or_default());
            ui.set_shelves(shelves.map(ModelRc::from).unwrap_or_default());
            ui.set_hero_index(0);
            ui.set_home_error(error.into());
            if from_list {
                if !loaded {
                    refresh_mine(app);
                }
                ui.set_home_scroll(app.home.borrow().mine_scroll);
            } else {
                ui.set_home_scroll(0.);
            }
        }
        None => load_tab(app, tab),
    }
}

/// An own list's page opens: where «Моё» is scrolled to, if it shows.
pub fn keep_mine_scroll(app: &Rc<App>) {
    if let Some(ui) = app.ui.upgrade()
        && ui.get_tab() == BOOKMARKS as i32
    {
        app.home.borrow_mut().mine_scroll = ui.get_home_scroll();
    }
}

/// Главная, from the start (after logging in, or «Повторить»).
pub fn load(app: &Rc<App>) {
    let tab = app.home.borrow().tab;
    if let Some(ui) = app.ui.upgrade() {
        ui.set_screen(1);
        ui.set_tab(tab as i32);
        // Through the own relay: the person's nickname, not the account's.
        if let Some(via) = app.client.via() {
            ui.set_user(if via.nick.is_empty() { "Kinopub".into() } else { via.nick.as_str().into() });
            return load_tab(app, tab);
        }
        if let Some(u) = app.client.user_cached() {
            ui.set_user(u.username.into());
        }
        let (client, weak) = (app.client.clone(), app.ui.clone());
        crate::bg::run(move || {
            if let Ok(u) = client.user() {
                on_ui(&weak, move |ui| ui.set_user(u.username.into()));
            }
        });
    }
    load_tab(app, tab);
}

fn load_tab(app: &Rc<App>, tab: usize) {
    let _t = kinopub_core::trace::span("home::load_tab");
    let Some(ui) = app.ui.upgrade() else { return };
    crate::nav::visit(app, crate::nav::Place::Tab(tab));
    ui.set_home_error("".into());
    ui.set_home_scroll(0.);
    let fixed = shelves_of(tab);
    let generation = {
        let mut m = app.home.borrow_mut();
        let p = &mut m.pages[tab];
        p.generation += 1;
        p.loaded = true;
        p.error.clear();
        p.heroes = Some(Rc::new(VecModel::<Hero>::default()));
        p.cards = fixed.iter().map(|_| Rc::new(VecModel::<Card>::default())).collect();
        p.folders.clear();
        p.shelves = Some(Rc::new(VecModel::from(
            fixed
                .iter()
                .zip(&p.cards)
                .map(|((title, style, _), cards)| Shelf {
                    title: title.as_str().into(),
                    wide: *style == WIDE,
                    loading: true,
                    cards: ModelRc::from(cards.clone()),
                    style: *style,
                    ..Default::default()
                })
                .collect::<Vec<_>>(),
        )));
        ui.set_heroes(p.heroes.clone().map(ModelRc::from).unwrap_or_default());
        ui.set_shelves(p.shelves.clone().map(ModelRc::from).unwrap_or_default());
        ui.set_hero_index(0);
        p.generation
    };
    load_banner(app, tab, generation);
    if tab == ANIME {
        load_anime(app, generation, &fixed);
    }
    load_shelves(app, tab, generation, &fixed);
    if tab == BOOKMARKS {
        load_mine(app, generation);
    }
}

/// `f` on a worker, with the client and the window to answer to.
fn job(app: &Rc<App>, f: impl FnOnce(&Client, slint::Weak<crate::AppWindow>) + Send + 'static) {
    let (client, weak) = (app.client.clone(), app.ui.clone());
    crate::bg::run(move || f(&client, weak));
}

/// The banner: what is watched most now, the page's kinds in turn.
fn load_banner(app: &Rc<App>, tab: usize, generation: u64) {
    let kinds = banner_of(tab);
    if kinds.is_empty() {
        return;
    }
    let per = 6 / kinds.len();
    let lib = app.library.clone();
    let pick = move |lists: Vec<Vec<Item>>| -> Vec<HeroData> {
        let lists: Vec<Vec<Item>> = lists
            .into_iter()
            .map(|l| l.into_iter().filter(|i| !i.posters.wide.is_empty() && shows(tab, i, &lib)).take(per).collect())
            .collect();
        in_turn(&lists, per)
    };
    job(app, move |client, weak| {
        // The kept answers first (read and parsed here, not on the UI
        // thread), then the fresh ones.
        let kept: Option<Vec<Vec<Item>>> = kinds.iter().map(|k| client.feed_cached(Feed::Hot, *k, 1).map(|p| p.items)).collect();
        if let Some(lists) = kept {
            let heroes = pick(lists);
            on_ui(&weak, move |_| with_app(|app| show_heroes(app, tab, generation, heroes)));
        }
        let mut lists = vec![];
        for k in &kinds {
            match client.feed(Feed::Hot, *k, 1) {
                Ok(p) => lists.push(p.items),
                Err(e) => return failed(&weak, tab, e),
            }
        }
        let heroes = pick(lists);
        on_ui(&weak, move |_| with_app(|app| show_heroes(app, tab, generation, heroes)));
    });
}

/// Banner titles from lists of a kind each, in turn (a movie, a series, a
/// movie…), `per` of each: each with its place in its own list.
fn in_turn(lists: &[Vec<Item>], per: usize) -> Vec<HeroData> {
    (0..per).flat_map(|i| lists.iter().filter_map(move |l| l.get(i)).map(move |it| hero(it, i))).collect()
}

/// Anime: all from the library, in the background (the page shows its
/// empty rows meanwhile).
fn load_anime(app: &Rc<App>, generation: u64, fixed: &[(String, i32, Source)]) {
    let tab = ANIME;
    let rows: Vec<(usize, bool, Anime)> = fixed
        .iter()
        .enumerate()
        .filter_map(|(n, (_, style, source))| match source {
            Source::Anime(a) => Some((n, *style == WIDE, *a)),
            _ => None,
        })
        .collect();
    let (library, weak) = (app.library.clone(), app.ui.clone());
    crate::bg::run(move || {
        use kinopub_core::library::{Filter, Sort};
        // Series and movies in turn: the most watched with a wide picture.
        let top = |kind: &str| -> Vec<Item> {
            let f = Filter { genre: ANIME_GENRE.into(), kinds: vec![kind.into()], sort: Sort::Popular, ..Default::default() };
            library.find("", &f, 30).into_iter().filter(|i| !i.posters.wide.is_empty()).take(3).collect()
        };
        let heroes = in_turn(&[top("serial"), top("movie")], 3);
        let shelves: Vec<(usize, Vec<CardData>)> =
            rows.into_iter().map(|(n, wide, a)| (n, library.find("", &anime_filter(a), 30).iter().map(|i| card(i, wide)).collect())).collect();
        on_ui(&weak, move |_| {
            with_app(|app| {
                show_heroes(app, tab, generation, heroes);
                for (n, cards) in shelves {
                    show_shelf(app, tab, generation, n, cards, true);
                }
            })
        });
    });
}

/// Each shelf of the page from its feed: the kept answer, then the fresh.
fn load_shelves(app: &Rc<App>, tab: usize, generation: u64, fixed: &[(String, i32, Source)]) {
    for (n, (_, style, source)) in fixed.iter().enumerate() {
        let (wide, source) = (*style == WIDE, *source);
        if let Source::Anime(_) = source {
            continue;
        }
        let local_first = matches!(source, Source::Watching);
        let lib = app.library.clone();
        job(app, move |client, weak| {
            let keep = |i: &Item| shows(tab, i, &lib);
            // The kept answer first (read and parsed here, not on the UI
            // thread), then the fresh one.
            let kept = fetch_cached(client, source, &keep);
            if local_first || kept.is_some() {
                on_ui(&weak, move |_| {
                    with_app(|app| {
                        let cards: Vec<CardData> = if local_first {
                            continue_cards(app, kept.as_deref().unwrap_or(&[]))
                        } else {
                            kept.iter().flatten().map(|i| card(i, wide)).collect()
                        };
                        show_shelf(app, tab, generation, n, cards, false)
                    })
                });
            }
            match fetch(client, source, &keep) {
                Ok(items) => on_ui(&weak, move |_| {
                    with_app(|app| {
                        let cards: Vec<CardData> =
                            if local_first { continue_cards(app, &items) } else { items.iter().map(|i| card(i, wide)).collect() };
                        show_shelf(app, tab, generation, n, cards, true)
                    })
                }),
                Err(e) => failed(&weak, tab, e),
            }
        });
    }
}

/// Моё: from the library at once; kino.pub's bookmark folders after, when
/// not anonymous.
fn load_mine(app: &Rc<App>, generation: u64) {
    let anonymous = crate::settings::anonymous();
    show_mine(app, generation, anonymous);
    if anonymous {
        return;
    }
    let lib = app.library.clone();
    job(app, move |client, weak| {
        let r = (|| -> kinopub_core::Result<()> {
            let v = client.get_json("bookmarks", &[])?;
            let folders: Vec<(i64, String)> = v["items"]
                .as_array()
                .map(|a| a.iter().filter_map(|f| Some((f["id"].as_i64()?, f["title"].as_str()?.to_string()))).collect())
                .unwrap_or_default();
            lib.put_folders(&folders);
            for (id, _) in &folders {
                let v = client.get_json(&format!("bookmarks/{id}"), &[("perpage", "200".into())])?;
                let items = v["items"].as_array().cloned().unwrap_or_default();
                lib.put_items(&items)?;
                let ids: Vec<i64> = items.iter().filter_map(|i| i["id"].as_i64()).collect();
                lib.put_folder_items(*id, &ids);
            }
            Ok(())
        })();
        match r {
            Ok(()) => on_ui(&weak, move |_| with_app(|app| show_mine(app, generation, true))),
            Err(e) => failed(&weak, BOOKMARKS, e),
        }
    });
}

/// «Моё»: what is being watched, the followed series' new episodes, the
/// viewer's own lists (none yet: what they are for), the followed, the
/// saved for later, the films watched; then kino.pub's bookmark folders (not
/// when anonymous). Empty shelves are left out (an own list stays, with a
/// word in place of its cards).
fn show_mine(app: &Rc<App>, generation: u64, done: bool) {
    let lib = &app.library;
    let item_of = |id: i64| lib.detail(id).or_else(|| lib.item(id));
    let follows = lib.listed("follows");
    let lists = crate::lists::held(app);
    // The news of the followed and of the series in own lists, in one go.
    let wanted: Vec<i64> = follows.iter().copied().chain(lists.iter().flat_map(|h| h.series())).collect();
    let news = news(app, &wanted);
    let with_news = |id: i64, wide: bool| -> Option<CardData> {
        let mut item = item_of(id)?;
        let n = news.get(&id);
        item.new = n.map_or(0, |n| n.new as i32);
        let mut c = card(&item, wide);
        if let Some(n) = n.filter(|n| n.new > 0 && wide)
            && let Some((s, e)) = n.next
        {
            c.subtitle = format!("Новых серий: {} · дальше С{s} Э{e}", n.new);
        } else if let Some(air) = n.and_then(|n| n.air.clone()) {
            // When the next one comes out (TMDB, through the server).
            c.subtitle = air;
        }
        Some(c)
    };
    let server = fetch_cached(&app.client, Source::Watching, &|_| true).unwrap_or_default();
    let mut rows = vec![Row::plain("Продолжить просмотр", WIDE, continue_cards(app, &server))];
    let mut fresh: Vec<(i64, usize)> = follows.iter().filter_map(|id| news.get(id).filter(|n| n.new > 0).map(|n| (*id, n.new))).collect();
    fresh.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
    rows.push(Row::plain("Новые серии", WIDE, fresh.iter().filter_map(|(id, _)| with_news(*id, true)).collect()));
    if lists.is_empty() {
        rows.push(crate::lists::invite());
    }
    for (k, h) in lists.iter().enumerate() {
        rows.push(crate::lists::row(app, h, &news, k == 0));
    }
    rows.push(Row::plain("Отслеживаю", POSTERS, follows.iter().filter_map(|id| with_news(*id, false)).collect()));
    rows.push(Row::plain("Хочу посмотреть", POSTERS, lib.listed("saved").into_iter().filter_map(|id| item_of(id).map(|i| card(&i, false))).collect()));
    rows.push(Row::plain("Просмотрено", POSTERS, lib.watched_films(60).into_iter().filter_map(|id| item_of(id).map(|i| card(&i, false))).collect()));
    if !crate::settings::anonymous() {
        for (id, title) in lib.folders() {
            rows.push(Row::plain(&title, POSTERS, lib.folder_items(id).iter().map(|i| card(i, false)).collect()));
        }
    }
    rows.retain(|r| !r.cards.is_empty() || !r.note.is_empty());
    {
        let mut m = app.home.borrow_mut();
        let p = &mut m.pages[BOOKMARKS];
        if p.generation != generation {
            return;
        }
        let Some(shelves) = p.shelves.clone() else { return };
        // The same rows as shown stay (drawn again in place, their changed
        // cards and words only); else the page's rows anew.
        let same = shelves.row_count() == rows.len()
            && p.cards.len() == rows.len()
            && rows.iter().enumerate().all(|(n, r)| {
                shelves.row_data(n).is_some_and(|s| s.title.as_str() == r.title && s.style == r.style && s.list.as_str() == r.list && s.head == r.head)
            });
        if same {
            for (n, r) in rows.iter().enumerate() {
                if let Some(mut s) = shelves.row_data(n)
                    && (s.info.as_str() != r.info || s.note.as_str() != r.note || s.action.as_str() != r.action)
                {
                    s.info = r.info.as_str().into();
                    s.note = r.note.as_str().into();
                    s.action = r.action.as_str().into();
                    shelves.set_row_data(n, s);
                }
            }
        } else {
            p.cards.clear();
            shelves.set_vec(vec![]);
            for r in &rows {
                let cards = Rc::new(VecModel::<Card>::default());
                p.cards.push(cards.clone());
                shelves.push(Shelf {
                    title: r.title.as_str().into(),
                    wide: r.style == WIDE,
                    loading: !done,
                    cards: ModelRc::from(cards),
                    style: r.style,
                    list: r.list.as_str().into(),
                    info: r.info.as_str().into(),
                    head: r.head,
                    note: r.note.as_str().into(),
                    action: r.action.as_str().into(),
                });
            }
        }
    }
    for (n, r) in rows.into_iter().enumerate() {
        show_shelf(app, BOOKMARKS, generation, n, r.cards, done);
    }
}

/// The series' news by id: through the household server its answer (it
/// reads kino.pub every half hour: the followed, and the series in own
/// lists); for the rest of `series`, from the title pages kept here.
pub fn news(app: &Rc<App>, series: &[i64]) -> std::collections::HashMap<i64, crate::lists::News> {
    let mut out = std::collections::HashMap::new();
    if app.client.via().is_some() {
        let v: serde_json::Value = app.library.meta("me_follows").and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
        for f in v["items"].as_array().into_iter().flatten() {
            let Some(id) = f["item"].as_i64() else { continue };
            let next = f["next"]["season"].as_i64().zip(f["next"]["number"].as_i64());
            let air = f["air"]["date"].as_str().filter(|d| !d.is_empty()).map(|d| {
                format!("С{} Э{} — {}", f["air"]["season"].as_i64().unwrap_or(0), f["air"]["number"].as_i64().unwrap_or(0), crate::detail::ru_date(d))
            });
            let done = f["episodes"].as_u64().unwrap_or(0) > 0 && f["watched"].as_u64().unwrap_or(0) > 0 && next.is_none();
            out.insert(id, crate::lists::News { new: f["new"].as_u64().unwrap_or(0) as usize, next, done, air });
        }
    }
    for &id in series {
        if !out.contains_key(&id)
            && let Some(n) = local_news(app, id)
        {
            out.insert(id, n);
        }
    }
    out
}

/// A series' news from its title page kept here (none: not kept, or no
/// episodes in it).
fn local_news(app: &Rc<App>, id: i64) -> Option<crate::lists::News> {
    let item = app.library.detail(id)?;
    let episodes: Vec<(i64, i64)> = item.seasons.iter().flat_map(|s| s.episodes.iter().map(move |e| (s.number as i64, e.number as i64))).collect();
    if episodes.is_empty() {
        return None;
    }
    let watched: std::collections::HashSet<(i64, i64)> =
        app.library.progress(id).into_iter().filter(|p| p.watched).map(|p| (p.season as i64, p.video as i64)).collect();
    Some(crate::lists::news_of(&episodes, &watched))
}

/// After playing: «Продолжить просмотр» again from the library.
pub fn progress_changed(app: &Rc<App>) {
    let generation = {
        let m = app.home.borrow();
        let p = &m.pages[HOME];
        if !p.loaded {
            return;
        }
        p.generation
    };
    let server = fetch_cached(&app.client, Source::Watching, &|_| true).unwrap_or_default();
    let cards = continue_cards(app, &server);
    show_shelf(app, HOME, generation, 0, cards, true);
}

/// What «Моё» shows changed in the library (a mark, a list, a film played):
/// drawn again at once if it shows, else when it shows again.
pub fn bookmarks_changed(app: &Rc<App>) {
    app.home.borrow_mut().pages[BOOKMARKS].loaded = false;
    if mine_shown(app) {
        refresh_mine(app);
    }
    crate::lists::changed(app);
}

/// The viewer's own changed elsewhere (another computer, the server's
/// news): «Продолжить просмотр» and «Моё» again (at once if it is shown).
pub fn mine_changed(app: &Rc<App>) {
    progress_changed(app);
    bookmarks_changed(app);
}

/// Home shows again (a title's page closed over it). «Моё» changed
/// meanwhile is drawn again where it was: the same tab is not picked again
/// (that would start it from the top).
pub fn shown_again(app: &Rc<App>) {
    if mine_shown(app) && !app.home.borrow().pages[BOOKMARKS].loaded {
        refresh_mine(app);
    }
    crate::lists::shown_again(app);
}

fn mine_shown(app: &Rc<App>) -> bool {
    app.ui.upgrade().is_some_and(|ui| ui.get_tab() == BOOKMARKS as i32 && ui.get_screen() == 1)
}

/// «Моё» from the library again, in place: its rows and unchanged cards
/// stay, and so does the page's scroll.
fn refresh_mine(app: &Rc<App>) {
    let generation = {
        let mut m = app.home.borrow_mut();
        let p = &mut m.pages[BOOKMARKS];
        if p.shelves.is_none() {
            return;
        }
        p.loaded = true;
        p.generation
    };
    show_mine(app, generation, true);
}

/// What was kept from the last time, if anything: what `keep` lets through.
fn fetch_cached(client: &Client, source: Source, keep: &dyn Fn(&Item) -> bool) -> Option<Vec<Item>> {
    let mut items = match source {
        Source::Watching => {
            let mut items = client.watching_serials_cached()?;
            items.extend(client.watching_movies_cached()?);
            items
        }
        Source::NewEpisodes => client.watching_serials_cached()?,
        Source::Feed(feed, kind) => return gather(|n| Ok(client.feed_cached(feed, kind, n)), keep).ok().flatten(),
        Source::Anime(_) => return None,
    };
    items.retain(|i| keep(i));
    Some(items)
}

/// The fresh list: what `keep` lets through.
fn fetch(client: &Client, source: Source, keep: &dyn Fn(&Item) -> bool) -> kinopub_core::Result<Vec<Item>> {
    let mut items = match source {
        Source::Watching => {
            let mut items = client.watching_serials()?;
            items.extend(client.watching_movies()?);
            items
        }
        Source::NewEpisodes => client.watching_serials()?,
        Source::Feed(feed, kind) => return Ok(gather(|n| client.feed(feed, kind, n).map(Some), keep)?.unwrap_or_default()),
        Source::Anime(_) => return Ok(vec![]),
    };
    items.retain(|i| keep(i));
    Ok(items)
}

/// A shelf's titles from a feed: as many as a page of it.
const SHELF: usize = 20;

/// A shelf's worth of a feed: what `keep` lets through of its pages in
/// turn, until there are as many as a page or no more (at most three pages:
/// Сериалы leaves out anime, at times most of a page). `page` gives page n,
/// None if not kept; a page after the first that fails or is not kept ends
/// it with what there is.
fn gather(mut page: impl FnMut(u32) -> kinopub_core::Result<Option<kinopub_core::Page<Item>>>, keep: &dyn Fn(&Item) -> bool) -> kinopub_core::Result<Option<Vec<Item>>> {
    let mut out: Vec<Item> = vec![];
    let mut seen = std::collections::HashSet::new();
    for n in 1..=3 {
        let p = match page(n) {
            Ok(Some(p)) => p,
            Ok(None) if n == 1 => return Ok(None),
            Err(e) if n == 1 => return Err(e),
            _ => break,
        };
        let more = p.has_more();
        // (A title may have moved to the next page meanwhile: once.)
        out.extend(p.items.into_iter().filter(|i| keep(i) && seen.insert(i.id)));
        if out.len() >= SHELF || !more {
            break;
        }
    }
    out.truncate(SHELF);
    Ok(Some(out))
}

/// A lost login goes back to the code; anything else shows over the page.
fn failed(weak: &slint::Weak<crate::AppWindow>, tab: usize, e: Error) {
    on_ui(weak, move |ui| {
        if matches!(e, Error::LoggedOut) {
            with_app(crate::login::start);
            return;
        }
        let text = format!("Не всё загрузилось: {e}");
        with_app(|app| app.home.borrow_mut().pages[tab].error = text.clone());
        if ui.get_tab() == tab as i32 {
            ui.set_home_error(text.into());
        }
    });
}

fn show_heroes(app: &Rc<App>, tab: usize, generation: u64, data: Vec<HeroData>) {
    let model = {
        let m = app.home.borrow();
        let p = &m.pages[tab];
        if p.generation != generation {
            return;
        }
        let Some(model) = p.heroes.clone() else { return };
        model
    };
    let same = model.row_count() == data.len() && data.iter().enumerate().all(|(i, h)| model.row_data(i).is_some_and(|r| r.id as i64 == h.id));
    if same {
        return;
    }
    // The fresh list over the kept one: the title shown stays, if it is
    // still there (the banner does not turn by itself under the pointer).
    let ui = app.ui.upgrade().filter(|_| app.home.borrow().tab == tab);
    let shown = ui.as_ref().and_then(|ui| model.row_data(ui.get_hero_index().max(0) as usize)).map(|r| i64::from(r.id));
    model.set_vec(vec![]);
    if let Some(ui) = &ui
        && !data.is_empty()
    {
        let at = shown.and_then(|id| data.iter().position(|h| h.id == id)).unwrap_or(0);
        ui.set_hero_index(at as i32);
        // Another title: its trailer (the index may stay as it was).
        if shown != Some(data[at].id) {
            crate::player::hero_shown(app, data[at].id as i32);
        }
    }
    for (i, h) in data.into_iter().enumerate() {
        let id = h.id;
        model.push(Hero {
            id: h.id as i32,
            title: h.title.into(),
            info: h.info.into(),
            badge: h.badge.into(),
            note: h.note.into(),
            rank: h.rank,
            plot: h.plot.into(),
            art: Default::default(),
            loaded: false,
            logo: Default::default(),
            has_logo: false,
        });
        hero_logo(app, tab, generation, i, id, h.imdb, h.series);
        crate::picture(app, &h.art, 1920, move |app, _, picture| {
            let m = app.home.borrow();
            let p = &m.pages[tab];
            if p.generation != generation {
                return;
            }
            // (The row may hold another title by now: the fresh list.)
            if let Some(model) = &p.heroes
                && let Some(mut row) = model.row_data(i)
                && i64::from(row.id) == id
            {
                row.art = picture;
                row.loaded = true;
                model.set_row_data(i, row);
            }
        });
    }
}

/// A big card's title `id` (card `i`) as its logo, when the open databases
/// have one (not put if the card holds another title by then).
fn card_logo(app: &Rc<App>, target: Target, i: usize, id: i64, imdb: i64, series: bool) {
    if imdb <= 0 || !crate::settings::get().extras {
        return;
    }
    let put = move |logo: String| {
        with_app(|app| {
            crate::picture(app, &logo, 600, move |app, _, picture| {
                if let Some(cards) = target.cards(app)
                    && let Some(mut row) = cards.row_data(i)
                    && i64::from(row.id) == id
                {
                    row.logo = picture;
                    row.has_logo = true;
                    cards.set_row_data(i, row);
                }
            });
        })
    };
    if let Some(e) = crate::extras::kept(imdb) {
        if !e.logo.is_empty() {
            put(e.logo);
        }
        return;
    }
    let weak = app.ui.clone();
    crate::bg::run(move || {
        let Some(e) = crate::extras::get(imdb, series) else { return };
        if !e.logo.is_empty() {
            on_ui(&weak, move |_| put(e.logo));
        }
    });
}

/// The ids of row `n` of the page shown.
pub fn shelf_ids(app: &Rc<App>, n: usize) -> Vec<i64> {
    let m = app.home.borrow();
    if m.tab >= m.pages.len() {
        return vec![];
    }
    let Some(cards) = m.pages[m.tab].cards.get(n) else { return vec![] };
    (0..cards.row_count()).filter_map(|i| cards.row_data(i)).map(|c| i64::from(c.id)).collect()
}

/// The banner's title `id` (row `i`) as its logo, when the open databases
/// have one. The logo comes late: the row may hold another title by then
/// (the kept list gave way to the fresh one), and then it is not put.
fn hero_logo(app: &Rc<App>, tab: usize, generation: u64, i: usize, id: i64, imdb: i64, series: bool) {
    if imdb <= 0 || !crate::settings::get().extras {
        return;
    }
    let put = move |logo: String| {
        with_app(|app| {
            crate::picture(app, &logo, 900, move |app, _, picture| {
                let m = app.home.borrow();
                let p = &m.pages[tab];
                if p.generation != generation {
                    return;
                }
                if let Some(model) = &p.heroes
                    && let Some(mut row) = model.row_data(i)
                    && i64::from(row.id) == id
                {
                    row.logo = picture;
                    row.has_logo = true;
                    model.set_row_data(i, row);
                }
            });
        })
    };
    // Known: at once; else asked in the background.
    if let Some(e) = crate::extras::kept(imdb) {
        if !e.logo.is_empty() {
            put(e.logo);
        }
        return;
    }
    let weak = app.ui.clone();
    crate::bg::run(move || {
        let Some(e) = crate::extras::get(imdb, series) else { return };
        if !e.logo.is_empty() {
            on_ui(&weak, move |_| put(e.logo));
        }
    });
}

/// A shelf's cards: kept ones first (`done` false), then fresh ones, which
/// replace them only if the list changed.
fn show_shelf(app: &Rc<App>, tab: usize, generation: u64, n: usize, data: Vec<CardData>, done: bool) {
    let (shelves, cards) = {
        let m = app.home.borrow();
        let p = &m.pages[tab];
        if p.generation != generation {
            return;
        }
        let (Some(shelves), Some(cards)) = (p.shelves.clone(), p.cards.get(n).cloned()) else { return };
        (shelves, cards)
    };
    let style = shelves.row_data(n).map_or(POSTERS, |s| s.style);
    let wide = style == WIDE;
    let mut data = data;
    match style {
        TOP10 => {
            data.truncate(10);
            for (i, c) in data.iter_mut().enumerate() {
                c.rank = i as i32 + 1;
            }
        }
        TALL => data.truncate(8),
        _ => {}
    }
    let logos: Vec<(i64, i64, bool)> = if style == TALL { data.iter().map(|c| (c.id, c.imdb, c.series)).collect() } else { vec![] };
    if put_cards(app, &cards, data, wide, Target::Shelf { tab, generation, n }) {
        for (i, (id, imdb, series)) in logos.into_iter().enumerate() {
            card_logo(app, Target::Shelf { tab, generation, n }, i, id, imdb, series);
        }
    }
    if let Some(mut s) = shelves.row_data(n)
        && (s.loading || done)
    {
        s.loading = false;
        shelves.set_row_data(n, s);
    }
}

/// Cards into `cards`: the same titles as shown keep their art, only their
/// words and marks change (no flash of the whole row after a film is
/// played); else the cards anew, their art to follow. True if anew.
pub fn put_cards(app: &Rc<App>, cards: &Rc<VecModel<Card>>, data: Vec<CardData>, wide: bool, target: Target) -> bool {
    let same = cards.row_count() == data.len() && data.iter().enumerate().all(|(i, c)| cards.row_data(i).is_some_and(|r| r.id as i64 == c.id));
    if !same {
        cards.set_vec(vec![]);
        fill(app, cards, data, wide, target);
        return true;
    }
    for (i, c) in data.iter().enumerate() {
        if let Some(mut r) = cards.row_data(i)
            && (r.badge.as_str() != c.badge || r.subtitle.as_str() != c.subtitle || r.progress != c.progress || r.rank != c.rank || r.dim != c.dim)
        {
            r.badge = c.badge.as_str().into();
            r.subtitle = c.subtitle.as_str().into();
            r.progress = c.progress;
            r.rank = c.rank;
            r.dim = c.dim;
            cards.set_row_data(i, r);
        }
    }
    false
}

/// Where a card's art goes once loaded.
#[derive(Clone, Copy)]
pub enum Target {
    Shelf { tab: usize, generation: u64, n: usize },
    Search { generation: u64 },
    /// «Похожее» on a title's page.
    Similar { generation: u64 },
    /// An own list's page.
    List { generation: u64 },
}

impl Target {
    /// The cards it means, if still shown.
    fn cards(self, app: &Rc<App>) -> Option<Rc<VecModel<Card>>> {
        match self {
            Target::Shelf { tab, generation, n } => {
                let m = app.home.borrow();
                let p = &m.pages[tab];
                (p.generation == generation).then(|| p.cards.get(n).cloned()).flatten()
            }
            Target::Search { generation } => crate::search::cards(app, generation),
            Target::Similar { generation } => crate::detail::similar_cards(app, generation),
            Target::List { generation } => crate::lists::cards(app, generation),
        }
    }
}

/// Cards into `model`, then their art as it comes: posters from IMDb (larger
/// and cleaner; asked once per title, kept in the library), kino.pub's where
/// IMDb has none or the open databases are off in the settings.
pub fn fill(app: &Rc<App>, model: &Rc<VecModel<Card>>, data: Vec<CardData>, wide: bool, target: Target) {
    let _t = kinopub_core::trace::span("home::fill");
    let first = model.row_count();
    let width = if wide { 640 } else { 340 };
    let imdb = !wide && crate::settings::get().extras;
    let ids: Vec<i64> = if imdb { data.iter().map(|c| c.imdb).filter(|&n| n > 0).collect() } else { Vec::new() };
    let known = app.library.posters(&ids);
    let mut later = Vec::new();
    for (k, c) in data.into_iter().enumerate() {
        let i = first + k;
        model.push(Card {
            id: c.id as i32,
            title: c.title.into(),
            subtitle: c.subtitle.into(),
            art: Default::default(),
            loaded: false,
            progress: c.progress,
            badge: c.badge.into(),
            rank: c.rank,
            meta: c.meta.into(),
            logo: Default::default(),
            has_logo: false,
            dim: c.dim,
        });
        let id = c.id;
        if imdb && c.imdb > 0 {
            match known.get(&c.imdb) {
                Some(url) if !url.is_empty() => art(app, &crate::extras::imdb_image(url, width), width, target, i, id),
                Some(_) => art(app, &c.art, width, target, i, id),
                None => later.push((i, id, c.imdb, c.art)),
            }
        } else {
            art(app, &c.art, width, target, i, id);
        }
    }
    if later.is_empty() {
        return;
    }
    // Not asked yet: IMDb in one go, then the pictures.
    let (weak, library) = (app.ui.clone(), app.library.clone());
    crate::bg::run(move || {
        let ids: Vec<i64> = later.iter().map(|l| l.2).collect();
        let got = crate::extras::posters(&ids);
        library.put_posters(&got);
        let got: std::collections::HashMap<i64, String> = got.into_iter().collect();
        on_ui(&weak, move |_| {
            with_app(|app| {
                for (i, id, n, fallback) in later {
                    match got.get(&n) {
                        Some(url) if !url.is_empty() => art(app, &crate::extras::imdb_image(url, width), width, target, i, id),
                        _ => art(app, &fallback, width, target, i, id),
                    }
                }
            })
        });
    });
}

/// A card's picture `width` px wide (twice the card: sharp on a 150–200 %
/// screen) into card `i` of `target`, if it still holds title `id` (a
/// fresh list may have put another title there meanwhile).
fn art(app: &Rc<App>, url: &str, width: u32, target: Target, i: usize, id: i64) {
    crate::picture(app, url, width, move |app, _, picture| {
        if let Some(cards) = target.cards(app)
            && let Some(mut row) = cards.row_data(i)
            && i64::from(row.id) == id
        {
            row.art = picture;
            row.loaded = true;
            cards.set_row_data(i, row);
        }
    });
}

/// «Дом дракона / House of the Dragon» → «Дом дракона».
pub fn local_title(title: &str) -> &str {
    title.split(" / ").next().unwrap_or(title).trim()
}

pub fn card(i: &Item, wide: bool) -> CardData {
    let genre = i.genres.first().map(|g| g.title.as_str()).unwrap_or("");
    let subtitle = match (i.year, genre) {
        (0, g) => g.to_string(),
        (y, "") => y.to_string(),
        (y, g) => format!("{y} · {g}"),
    };
    let art = if wide && !i.posters.wide.is_empty() { &i.posters.wide } else { &i.posters.big };
    CardData {
        id: i.id,
        title: local_title(&i.title).to_string(),
        subtitle,
        art: art.clone(),
        badge: if i.new > 0 { format!("+{}", i.new) } else { String::new() },
        progress: 0.,
        rank: 0,
        meta: meta(i),
        imdb: i.imdb,
        series: i.is_series(),
        dim: false,
    }
}

/// «Фильм · Драма · Боевик».
pub fn meta(i: &Item) -> String {
    let kind = match i.kind.as_str() {
        "movie" | "4k" | "3d" => "Фильм",
        "serial" => "Сериал",
        "docuserial" | "documovie" => "Документальный",
        "tvshow" => "ТВ-шоу",
        "concert" => "Концерт",
        _ => "",
    };
    std::iter::once(kind.to_string()).chain(i.genres.iter().take(2).map(|g| g.title.clone())).filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · ")
}

/// «Продолжить просмотр» from this computer first: titles started here,
/// newest first, with how far and what is left; then kino.pub's own list
/// (other devices) without those.
fn continue_cards(app: &Rc<App>, server: &[Item]) -> Vec<CardData> {
    let mut out = vec![];
    let mut seen = std::collections::HashSet::new();
    for (id, p) in app.library.recent(30) {
        // A finished movie has nothing to continue; a series goes on.
        let Some(item) = app.library.detail(id).or_else(|| app.library.item(id)) else { continue };
        if p.watched && !item.is_series() {
            continue;
        }
        seen.insert(id);
        let mut c = card(&item, true);
        let left = ((p.duration - p.time).max(0) + 59) / 60;
        c.subtitle = match (item.is_series(), p.watched) {
            (true, true) => format!("С{} Э{} просмотрена", p.season, p.video),
            (true, false) => format!("С{} Э{} · осталось {left} мин", p.season, p.video),
            _ => format!("Осталось {left} мин"),
        };
        if !p.watched && p.duration > 0 {
            c.progress = (p.time as f32 / p.duration as f32).clamp(0.02, 1.);
        }
        out.push(c);
    }
    out.extend(server.iter().filter(|i| !seen.contains(&i.id)).map(|i| card(i, true)));
    out
}

/// A banner title; `place` is its place among what is watched now.
fn hero(i: &Item, place: usize) -> HeroData {
    let mut info = meta(i);
    if let Some(r) = i.imdb_rating.filter(|r| *r > 0.) {
        info = format!("{info} · IMDb {r:.1}");
    }
    // This year's, or a series with new episodes: news.
    let year = this_year();
    let badge = if i.is_series() && i.new > 0 {
        "Новые серии"
    } else if i.year >= year {
        "Новинка"
    } else {
        ""
    };
    let what = if i.is_series() { "сериал" } else { "фильм" };
    HeroData {
        rank: place as i32 + 1,
        id: i.id,
        title: local_title(&i.title).to_string(),
        info,
        plot: i.plot.clone(),
        art: i.posters.wide.clone(),
        imdb: i.imdb,
        series: i.is_series(),
        badge: badge.into(),
        note: format!("№{} {what} сейчас на kino.pub", place + 1),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn titles_keep_the_russian_name() {
        assert_eq!(super::local_title("Дом дракона / House of the Dragon"), "Дом дракона");
        assert_eq!(super::local_title("Interstellar"), "Interstellar");
    }

    #[test]
    fn every_page_has_shelves() {
        for tab in [super::HOME, super::MOVIES, super::SERIES] {
            assert!(!super::shelves_of(tab).is_empty());
            assert!(!super::banner_of(tab).is_empty());
        }
        assert!(super::banner_of(super::BOOKMARKS).is_empty());
    }

    use kinopub_core::{Item, Named, Page, Pagination, library::Library};

    /// A series `id`: anime, or a drama.
    fn title(id: i64, anime: bool) -> Item {
        let genre = if anime { "Аниме" } else { "Драма" };
        Item { id, kind: "serial".into(), genres: vec![Named { id: 1, title: genre.into() }], ..Default::default() }
    }

    /// Page `n` of five: titles `ids`, the odd ones anime.
    fn page(n: u32, ids: std::ops::RangeInclusive<i64>) -> Page<Item> {
        Page { items: ids.map(|id| title(id, id % 2 == 1)).collect(), pagination: Pagination { current: n as i32, total: 5, ..Default::default() } }
    }

    #[test]
    fn movies_and_series_leave_anime_to_its_page() {
        let lib = Library::in_memory().unwrap();
        let (anime, drama) = (title(1, true), title(2, false));
        for tab in [super::MOVIES, super::SERIES] {
            assert!(!super::shows(tab, &anime, &lib));
            assert!(super::shows(tab, &drama, &lib));
        }
        assert!(super::shows(super::HOME, &anime, &lib));
        // A list without genres («watching»): by the title's card.
        lib.put_items(&[serde_json::json!({"id": 7, "type": "serial", "title": "Наруто", "genres": [{"id": 25, "title": "Аниме"}]})]).unwrap();
        assert!(!super::shows(super::SERIES, &Item { id: 7, ..Default::default() }, &lib));
        assert!(super::shows(super::SERIES, &Item { id: 8, ..Default::default() }, &lib));
    }

    #[test]
    fn a_shelf_fills_from_the_next_pages() {
        let no_anime = |i: &Item| i.id % 2 == 0;
        // Half anime: three pages (two titles moved to the second meanwhile).
        let mut asked = vec![];
        let got = super::gather(
            |n| {
                asked.push(n);
                Ok(Some(match n {
                    1 => page(1, 1..=20),
                    2 => page(2, 19..=38),
                    _ => page(n, 39..=58),
                }))
            },
            &no_anime,
        )
        .unwrap()
        .unwrap();
        assert_eq!(asked, [1, 2, 3]);
        let ids: Vec<i64> = got.iter().map(|i| i.id).collect();
        // As many as a page.
        assert_eq!(ids, (2..=40).step_by(2).collect::<Vec<_>>());
        // Nothing left out: one page.
        let mut asked = 0;
        let got = super::gather(
            |n| {
                asked += 1;
                Ok(Some(page(n, 1..=20)))
            },
            &|_| true,
        )
        .unwrap()
        .unwrap();
        assert_eq!((asked, got.len()), (1, 20));
    }

    #[test]
    fn the_banner_takes_kinds_in_turn() {
        let (series, movies) = (vec![title(1, true), title(3, true), title(5, true)], vec![title(2, true)]);
        let got: Vec<(i64, i32)> = super::in_turn(&[series, movies], 3).iter().map(|h| (h.id, h.rank)).collect();
        assert_eq!(got, [(1, 1), (2, 1), (3, 2), (5, 3)]);
    }

    #[test]
    fn a_shelf_takes_what_pages_there_are() {
        let no_anime = |i: &Item| i.id % 2 == 0;
        // As kept: the first page only.
        let got = super::gather(|n| Ok((n == 1).then(|| page(1, 1..=20))), &no_anime).unwrap().unwrap();
        assert_eq!(got.len(), 10);
        assert!(super::gather(|_| Ok(None), &no_anime).unwrap().is_none());
        // The second fails: the first's; the first fails: the error.
        let got = super::gather(|n| if n == 1 { Ok(Some(page(1, 1..=20))) } else { Err(kinopub_core::Error::Network("off".into())) }, &no_anime);
        assert_eq!(got.unwrap().unwrap().len(), 10);
        assert!(super::gather(|_| Err(kinopub_core::Error::Network("off".into())), &no_anime).is_err());
        // The last page: no more asked.
        let mut last = page(5, 1..=6);
        last.pagination.current = 5;
        let mut asked = 0;
        let got = super::gather(
            |_| {
                asked += 1;
                Ok(Some(last.clone()))
            },
            &no_anime,
        )
        .unwrap()
        .unwrap();
        assert_eq!((asked, got.len()), (1, 3));
    }
}
