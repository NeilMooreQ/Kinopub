//! The pages under the top bar: Главная, Фильмы, Сериалы — a banner of what
//! is watched now, then shelves — and Закладки, a shelf per folder. Each
//! shelf loads on its own worker and shows as soon as it comes; art follows,
//! card by card. A page stays loaded: going back to it is instant.
use crate::{App, Card, Hero, Shelf, on_ui, with_app};
use kinopub_core::{Client, ContentType, Error, Feed, Item};
use slint::{Model, ModelRc, VecModel};
use std::rc::Rc;

pub const HOME: usize = 0;
pub const MOVIES: usize = 1;
pub const SERIES: usize = 2;
pub const BOOKMARKS: usize = 3;
pub const SEARCH: usize = 4;

#[derive(Clone, Copy)]
enum Source {
    /// Series with new episodes, then movies started.
    Watching,
    /// Only series with new episodes.
    NewEpisodes,
    Feed(Feed, ContentType),
    Folder(i64),
}

/// A page's shelves: (title, wide cards, where from).
fn shelves_of(tab: usize) -> Vec<(String, bool, Source)> {
    use ContentType::*;
    use Feed::*;
    let s = |t: &str, wide: bool, src: Source| (t.to_string(), wide, src);
    match tab {
        HOME => vec![
            s("Продолжить просмотр", true, Source::Watching),
            s("Сейчас смотрят: фильмы", false, Source::Feed(Hot, Movie)),
            s("Сейчас смотрят: сериалы", false, Source::Feed(Hot, Serial)),
            s("Новые фильмы", false, Source::Feed(Fresh, Movie)),
            s("Новые сериалы", false, Source::Feed(Fresh, Serial)),
            s("Популярные фильмы", false, Source::Feed(Popular, Movie)),
            s("Популярные сериалы", false, Source::Feed(Popular, Serial)),
            s("В 4K", false, Source::Feed(Fresh, FourK)),
        ],
        MOVIES => vec![
            s("Сейчас смотрят", false, Source::Feed(Hot, Movie)),
            s("Новинки", false, Source::Feed(Fresh, Movie)),
            s("Популярные", false, Source::Feed(Popular, Movie)),
            s("В 4K", false, Source::Feed(Fresh, FourK)),
            s("Документальные", false, Source::Feed(Fresh, DocuMovie)),
            s("Концерты", false, Source::Feed(Fresh, Concert)),
        ],
        SERIES => vec![
            s("Новые серии", true, Source::NewEpisodes),
            s("Сейчас смотрят", false, Source::Feed(Hot, Serial)),
            s("Новинки", false, Source::Feed(Fresh, Serial)),
            s("Популярные", false, Source::Feed(Popular, Serial)),
            s("Документальные сериалы", false, Source::Feed(Fresh, DocuSerial)),
            s("ТВ-шоу", false, Source::Feed(Fresh, TvShow)),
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
    error: String,
}

#[derive(Default)]
pub struct Models {
    pages: [Page; 4],
    tab: usize,
}

/// A card's data, off the UI thread.
pub struct CardData {
    id: i64,
    title: String,
    subtitle: String,
    art: String,
    badge: String,
}

struct HeroData {
    id: i64,
    title: String,
    info: String,
    plot: String,
    art: String,
}

/// The top bar's tab: a page (loaded the first time), or search.
pub fn pick_tab(app: &Rc<App>, tab: usize) {
    let Some(ui) = app.ui.upgrade() else { return };
    ui.set_tab(tab as i32);
    if tab == SEARCH {
        return;
    }
    app.home.borrow_mut().tab = tab;
    let shown = {
        let m = app.home.borrow();
        let p = &m.pages[tab];
        p.loaded.then(|| (p.heroes.clone(), p.shelves.clone(), p.error.clone()))
    };
    match shown {
        Some((heroes, shelves, error)) => {
            ui.set_heroes(heroes.map(ModelRc::from).unwrap_or_default());
            ui.set_shelves(shelves.map(ModelRc::from).unwrap_or_default());
            ui.set_hero_index(0);
            ui.set_home_error(error.into());
            ui.set_home_scroll(0.);
        }
        None => load_tab(app, tab),
    }
}

/// Главная, from the start (after logging in, or «Повторить»).
pub fn load(app: &Rc<App>) {
    let tab = app.home.borrow().tab;
    if let Some(ui) = app.ui.upgrade() {
        ui.set_screen(1);
        ui.set_tab(tab as i32);
        let (client, weak) = (app.client.clone(), app.ui.clone());
        std::thread::spawn(move || {
            if let Ok(u) = client.user() {
                on_ui(&weak, move |ui| ui.set_user(u.username.into()));
            }
        });
    }
    load_tab(app, tab);
}

fn load_tab(app: &Rc<App>, tab: usize) {
    let Some(ui) = app.ui.upgrade() else { return };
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
        p.shelves = Some(Rc::new(VecModel::from(
            fixed
                .iter()
                .zip(&p.cards)
                .map(|((title, wide, _), cards)| Shelf {
                    title: title.as_str().into(),
                    wide: *wide,
                    loading: true,
                    cards: ModelRc::from(cards.clone()),
                })
                .collect::<Vec<_>>(),
        )));
        ui.set_heroes(p.heroes.clone().map(ModelRc::from).unwrap_or_default());
        ui.set_shelves(p.shelves.clone().map(ModelRc::from).unwrap_or_default());
        ui.set_hero_index(0);
        p.generation
    };
    let worker = |job: Box<dyn FnOnce(&Client, slint::Weak<crate::AppWindow>) + Send>| {
        let (client, weak) = (app.client.clone(), app.ui.clone());
        std::thread::spawn(move || job(&client, weak));
    };
    // The banner: what is watched most now, the page's kinds in turn.
    let kinds = banner_of(tab);
    if !kinds.is_empty() {
        worker(Box::new(move |client, weak| {
            let per = 6 / kinds.len();
            let mut lists = vec![];
            for k in &kinds {
                match client.feed(Feed::Hot, *k, 1) {
                    Ok(p) => lists.push(p.items.into_iter().filter(|i| !i.posters.wide.is_empty()).take(per).collect::<Vec<_>>()),
                    Err(e) => return failed(&weak, tab, e),
                }
            }
            // Interleaved: a movie, a series, a movie…
            let heroes: Vec<HeroData> =
                (0..per).flat_map(|i| lists.iter().filter_map(move |l| l.get(i))).map(hero).collect();
            on_ui(&weak, move |_| with_app(|app| show_heroes(app, tab, generation, heroes)));
        }));
    }
    for (n, (_, wide, source)) in fixed.iter().enumerate() {
        let (wide, source) = (*wide, *source);
        worker(Box::new(move |client, weak| match fetch(client, source) {
            Ok(items) => {
                let cards: Vec<CardData> = items.iter().map(|i| card(i, wide)).collect();
                on_ui(&weak, move |_| with_app(|app| show_shelf(app, tab, generation, n, cards)));
            }
            Err(e) => failed(&weak, tab, e),
        }));
    }
    // Bookmarks: the folders first, then a shelf each.
    if tab == BOOKMARKS {
        worker(Box::new(move |client, weak| match client.bookmark_folders() {
            Ok(folders) => {
                let folders: Vec<(i64, String)> = folders.into_iter().map(|f| (f.id, f.title)).collect();
                let ids: Vec<i64> = folders.iter().map(|f| f.0).collect();
                on_ui(&weak, move |_| with_app(|app| add_folders(app, generation, folders)));
                for (n, id) in ids.into_iter().enumerate() {
                    let weak = weak.clone();
                    let client_items = fetch(client, Source::Folder(id));
                    match client_items {
                        Ok(items) => {
                            let cards: Vec<CardData> = items.iter().map(|i| card(i, false)).collect();
                            on_ui(&weak, move |_| with_app(|app| show_shelf(app, BOOKMARKS, generation, n, cards)));
                        }
                        Err(e) => failed(&weak, BOOKMARKS, e),
                    }
                }
            }
            Err(e) => failed(&weak, BOOKMARKS, e),
        }));
    }
}

/// Bookmarks: an empty shelf per folder, filled as each comes.
fn add_folders(app: &Rc<App>, generation: u64, folders: Vec<(i64, String)>) {
    let mut m = app.home.borrow_mut();
    let p = &mut m.pages[BOOKMARKS];
    if p.generation != generation {
        return;
    }
    let Some(shelves) = p.shelves.clone() else { return };
    if folders.is_empty() {
        p.error = "Закладок пока нет: добавьте их на kino.pub".into();
        drop(m);
        if let Some(ui) = app.ui.upgrade()
            && ui.get_tab() == BOOKMARKS as i32
        {
            ui.set_home_error("Закладок пока нет: добавьте их на kino.pub".into());
        }
        return;
    }
    for (_, title) in folders {
        let cards = Rc::new(VecModel::<Card>::default());
        p.cards.push(cards.clone());
        shelves.push(Shelf { title: title.into(), wide: false, loading: true, cards: ModelRc::from(cards) });
    }
}

fn fetch(client: &Client, source: Source) -> kinopub_core::Result<Vec<Item>> {
    match source {
        Source::Watching => {
            let mut items = client.watching_serials()?;
            items.extend(client.watching_movies()?);
            Ok(items)
        }
        Source::NewEpisodes => client.watching_serials(),
        Source::Feed(feed, kind) => Ok(client.feed(feed, kind, 1)?.items),
        Source::Folder(id) => Ok(client.bookmarks(id, 1)?.items),
    }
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
    for (i, h) in data.into_iter().enumerate() {
        model.push(Hero {
            id: h.id as i32,
            title: h.title.into(),
            info: h.info.into(),
            plot: h.plot.into(),
            art: Default::default(),
            loaded: false,
        });
        let weak = app.ui.clone();
        app.images.load(&h.art, 1920, move |px| {
            on_ui(&weak, move |_| {
                with_app(|app| {
                    let m = app.home.borrow();
                    let p = &m.pages[tab];
                    if p.generation != generation {
                        return;
                    }
                    if let Some(model) = &p.heroes
                        && let Some(mut row) = model.row_data(i)
                    {
                        row.art = slint::Image::from_rgba8(px);
                        row.loaded = true;
                        model.set_row_data(i, row);
                    }
                })
            })
        });
    }
}

fn show_shelf(app: &Rc<App>, tab: usize, generation: u64, n: usize, data: Vec<CardData>) {
    let (shelves, cards) = {
        let m = app.home.borrow();
        let p = &m.pages[tab];
        if p.generation != generation {
            return;
        }
        let (Some(shelves), Some(cards)) = (p.shelves.clone(), p.cards.get(n).cloned()) else { return };
        (shelves, cards)
    };
    let wide = shelves.row_data(n).is_some_and(|s| s.wide);
    fill(app, &cards, data, wide, Target::Shelf { tab, generation, n });
    if let Some(mut s) = shelves.row_data(n) {
        s.loading = false;
        shelves.set_row_data(n, s);
    }
}

/// Where a card's art goes once loaded.
#[derive(Clone, Copy)]
pub enum Target {
    Shelf { tab: usize, generation: u64, n: usize },
    Search { generation: u64 },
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
        }
    }
}

/// Cards into `model`, then their art as it comes.
pub fn fill(app: &Rc<App>, model: &Rc<VecModel<Card>>, data: Vec<CardData>, wide: bool, target: Target) {
    let first = model.row_count();
    for (k, c) in data.into_iter().enumerate() {
        let i = first + k;
        model.push(Card {
            id: c.id as i32,
            title: c.title.into(),
            subtitle: c.subtitle.into(),
            art: Default::default(),
            loaded: false,
            progress: 0.,
            badge: c.badge.into(),
        });
        let weak = app.ui.clone();
        // Twice the card's width: sharp on a 150–200 % screen.
        app.images.load(&c.art, if wide { 640 } else { 340 }, move |px| {
            on_ui(&weak, move |_| {
                with_app(|app| {
                    if let Some(cards) = target.cards(app)
                        && let Some(mut row) = cards.row_data(i)
                    {
                        row.art = slint::Image::from_rgba8(px);
                        row.loaded = true;
                        cards.set_row_data(i, row);
                    }
                })
            })
        });
    }
}

/// «Дом дракона / House of the Dragon» → «Дом дракона».
fn local_title(title: &str) -> &str {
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
    }
}

fn hero(i: &Item) -> HeroData {
    let mut info: Vec<String> = vec![];
    if i.year > 0 {
        info.push(i.year.to_string());
    }
    info.extend(i.genres.iter().take(2).map(|g| g.title.clone()));
    if let Some(r) = i.imdb_rating.filter(|r| *r > 0.) {
        info.push(format!("IMDb {r:.1}"));
    }
    HeroData {
        id: i.id,
        title: local_title(&i.title).to_string(),
        info: info.join(" · "),
        plot: i.plot.clone(),
        art: i.posters.wide.clone(),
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
}
